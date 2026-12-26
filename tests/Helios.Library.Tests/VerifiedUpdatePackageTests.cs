using System.IO.Compression;
using System.Security.Cryptography;
using System.Security.Cryptography.Pkcs;
using System.Security.Cryptography.X509Certificates;
using Helios.Library;

namespace Helios.Library.Tests;

public sealed class VerifiedUpdatePackageTests
{
    private const string Identity = "KB01111.HeliosLauncher";
    private const string Publisher = "CN=Helios Launcher";
    private static readonly UpdateOffer Offer = new(new Version(0, 5, 33, 0), true, false,
        new Uri("https://github.com/KB01111/helios/releases/download/v0.5.33/Helios-Desktop-0.5.33-x64.msix"),
        new Uri("https://github.com/KB01111/helios/releases/download/v0.5.33/build-info.json"), null,
        new Uri("https://github.com/KB01111/helios/releases/tag/v0.5.33"));

    [Fact]
    public async Task Rehashes_exact_local_file_even_if_download_was_already_verified()
    {
        using var fixture = new PackageFixture();
        var expected = fixture.Metadata;
        // Rewrite the downloaded pathname with a different package carrying the same manifest and CMS signer.
        fixture.WritePackage("replacement payload");
        var error = await Assert.ThrowsAsync<InvalidDataException>(() => VerifiedUpdatePackage.OpenAsync(
            fixture.Path, Offer, expected, Identity, Publisher, fixture.Thumbprint, CancellationToken.None));
        Assert.Contains("SHA-256", error.Message);
        // A refused lease must not leave the staging file locked.
        using var write = File.Open(fixture.Path, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
    }

    [Fact]
    public async Task Verified_handoff_keeps_read_lease_open_until_deployment_finishes()
    {
        using var fixture = new PackageFixture();
        var lease = await VerifiedUpdatePackage.OpenAsync(fixture.Path, Offer, fixture.Metadata,
            Identity, Publisher, fixture.Thumbprint, CancellationToken.None);
        try
        {
            Assert.Equal(new Uri(fixture.Path), lease.SourceUri);
            // PackageManager can open a second reader; it needs no overwrite, delete or move access.
            using (var read = File.Open(fixture.Path, FileMode.Open, FileAccess.Read, FileShare.Read))
                Assert.True(read.Length > 0);
            if (OperatingSystem.IsWindows())
            {
                AssertDenied(() => { using var write = File.Open(fixture.Path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite); });
                AssertDenied(() => File.Move(fixture.Path, fixture.Path + ".moved"));
                AssertDenied(() => File.Delete(fixture.Path));
                string directory = System.IO.Path.GetDirectoryName(fixture.Path)!;
                AssertDenied(() => Directory.Move(directory, directory + ".moved"));
            }
        }
        finally { await lease.DisposeAsync(); }
        // On normal completion, cleanup can remove the file; the lease has not permanently locked it.
        File.Move(fixture.Path, fixture.Path + ".moved");
        File.Move(fixture.Path + ".moved", fixture.Path);
    }

    [Fact]
    public async Task Matching_hash_is_not_enough_when_manifest_differs()
    {
        using var fixture = new PackageFixture();
        fixture.WritePackage("payload", identity: "Other.App");
        await Assert.ThrowsAsync<InvalidDataException>(() => VerifiedUpdatePackage.OpenAsync(fixture.Path, Offer,
            fixture.Metadata, Identity, Publisher, fixture.Thumbprint, CancellationToken.None));
    }

    [Fact]
    public async Task Matching_hash_is_not_enough_when_cms_signer_differs()
    {
        using var expected = new PackageFixture();
        using var actual = new PackageFixture();
        var metadata = actual.Metadata with { Thumbprint = expected.Thumbprint };
        await Assert.ThrowsAsync<InvalidDataException>(() => VerifiedUpdatePackage.OpenAsync(actual.Path, Offer,
            metadata, Identity, Publisher, expected.Thumbprint, CancellationToken.None));
    }

    [Fact]
    public async Task Cancellation_refuses_handoff_and_releases_file()
    {
        using var fixture = new PackageFixture();
        using var cancellation = new CancellationTokenSource();
        cancellation.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => VerifiedUpdatePackage.OpenAsync(fixture.Path,
            Offer, fixture.Metadata, Identity, Publisher, fixture.Thumbprint, cancellation.Token));
        using var write = File.Open(fixture.Path, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
    }

    private static void AssertDenied(Action mutation)
    {
        // Win32 can expose a sharing violation or AccessDenied depending on the operation/filesystem.
        var error = Record.Exception(mutation);
        Assert.True(error is IOException or UnauthorizedAccessException, $"Expected sharing/access refusal, got {error}");
    }

    /// <summary>A ZIP fixture with an authentic CMS envelope, not an actual deployable Windows package.</summary>
    private sealed class PackageFixture : IDisposable
    {
        private readonly string _directory = Directory.CreateTempSubdirectory("helios-update-test-").FullName;
        private readonly RSA _rsa = RSA.Create(2048);
        private readonly X509Certificate2 _certificate;
        public string Path => System.IO.Path.Combine(_directory, "fixture.msix");
        public string Thumbprint => _certificate.Thumbprint;
        public UpdateMetadata Metadata
        {
            get { using var file = File.OpenRead(Path); return new(true, Convert.ToHexString(SHA256.HashData(file)), Thumbprint); }
        }
        public PackageFixture()
        {
            var request = new CertificateRequest(Publisher, _rsa, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
            _certificate = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddDays(-1), DateTimeOffset.UtcNow.AddDays(1));
            WritePackage("payload");
        }
        public void WritePackage(string payload, string identity = Identity)
        {
            using var file = File.Create(Path);
            using var archive = new ZipArchive(file, ZipArchiveMode.Create);
            using (var manifest = new StreamWriter(archive.CreateEntry("AppxManifest.xml").Open()))
                manifest.Write($"""
                    <Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10">
                      <Identity Name="{identity}" Publisher="{Publisher}" Version="0.5.33.0" ProcessorArchitecture="x64" />
                    </Package>
                    """);
            var cms = new SignedCms(new ContentInfo("fixture content"u8.ToArray()));
            cms.ComputeSignature(new CmsSigner(_certificate) { IncludeOption = X509IncludeOption.EndCertOnly });
            using (var signature = archive.CreateEntry("AppxSignature.p7x").Open())
                signature.Write([.. "PKCX"u8, .. cms.Encode()]);
            using var data = new StreamWriter(archive.CreateEntry("payload.txt").Open());
            data.Write(payload);
        }
        public void Dispose()
        {
            _certificate.Dispose(); _rsa.Dispose(); Directory.Delete(_directory, recursive: true);
        }
    }
}
