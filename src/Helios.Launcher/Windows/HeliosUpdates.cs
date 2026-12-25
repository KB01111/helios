using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text;
using Helios.Library;
using Windows.ApplicationModel;
using Windows.Management.Deployment;
using Windows.Storage;

namespace Helios_Launcher.Windows;

/// <summary>On-demand update discovery and Windows deployment. Never installs certificates, runs scripts, forces shutdown,
/// or changes the existing stable/preview or Desktop/Xbox channel. Registered Stable feeds stay Windows-managed.</summary>
internal static class HeliosUpdates
{
    private const string Identity = "KB01111.HeliosLauncher";
    private const int TextLimit = 2 * 1024 * 1024;
    private static readonly HttpClient Http = new(new HttpClientHandler { AllowAutoRedirect = false })
    {
        Timeout = TimeSpan.FromMinutes(10),
    };

    internal sealed record Installed(Version Version, string Publisher, bool Xbox, bool StableFeedRegistered, string? SignerThumbprint);
    internal sealed record CheckResult(Installed Current, bool Preview, UpdateOffer? Offer, UpdateMetadata? Metadata);

    internal static async Task<Installed> ReadInstalledAsync(CancellationToken cancellation)
    {
        var package = Package.Current;
        var id = package.Id;
        var version = id.Version;
        if (package.IsDevelopmentMode || id.Name != Identity || id.Architecture != global::Windows.System.ProcessorArchitecture.X64
            || version.Revision != 0)
            throw new InvalidOperationException("Install an official x64 Helios release before using updates.");
        var manifest = Path.Combine(package.InstalledLocation.Path, "AppxManifest.xml");
        string xml = await File.ReadAllTextAsync(manifest, cancellation);
        bool xbox = UpdatePolicy.IsXboxManifest(xml);
        Uri? associated = package.GetAppInstallerInfo()?.Uri;
        if (associated is not null && (associated.AbsoluteUri != UpdatePolicy.StableFeed || xbox))
            throw new InvalidOperationException("This installation uses a different update feed. Update through that feed instead.");
        // An unavailable or unreadable installed signature does not prevent detection, but blocks direct installation.
        // Package.SignatureKind is only a certificate category, not proof of the installed certificate's thumbprint.
        // The About page distinguishes this fail-closed state from a nonmatching release signer.
        string? thumbprint = null;
        if (associated is null)
        {
            try
            {
                await using var signature = File.OpenRead(Path.Combine(package.InstalledLocation.Path, "AppxSignature.p7x"));
                thumbprint = await ReadSignerThumbprintAsync(signature, cancellation);
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException or CryptographicException or InvalidDataException)
            {
                System.Diagnostics.Debug.WriteLine(error);
            }
        }
        return new(new Version(version.Major, version.Minor, version.Build, version.Revision), id.Publisher, xbox, associated is not null, thumbprint);
    }

    internal static async Task<CheckResult> CheckAsync(CancellationToken cancellation)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        timeout.CancelAfter(TimeSpan.FromSeconds(30));
        var token = timeout.Token;
        var current = await ReadInstalledAsync(token);
        bool preview = false;
        if (!current.StableFeedRegistered)
        {
            // A standalone MSIX does not declare its release stream. Resolve its own exact published tag.
            preview = UpdatePolicy.CurrentIsPreview(await ReadTextAsync(new Uri($"{UpdatePolicy.Api}/tags/v{current.Version.ToString(3)}"), token), current.Version, current.Xbox);
        }
        var endpoint = new Uri(preview ? $"{UpdatePolicy.Api}?per_page=30" : $"{UpdatePolicy.Api}/latest");
        UpdateOffer? offer = UpdatePolicy.Latest(await ReadTextAsync(endpoint, token), current.Version, preview, current.Xbox);
        var info = offer is null ? null : UpdatePolicy.VerifyMetadata(offer, await ReadTextAsync(offer.MetadataUri, token), current.Publisher, current.SignerThumbprint);
        if (offer is { Preview: false })
            UpdatePolicy.VerifyStableFeed(await ReadTextAsync(offer.FeedUri!, token), offer, Identity, current.Publisher);
        return new(current, preview, offer, info);
    }

    /// <summary>Recheck after an explicit Install click, stage only the same offer, then delegate trust and registration to Windows.
    /// A standalone package is downloaded once, compared to its SHA-256, and checked for the exact manifest and signer
    /// before deployment. An App Installer-associated copy stays Windows-managed: the canonical feed can redirect and
    /// re-fetch a different package, so we never bypass that association or claim the exact inspected bytes were installed.</summary>
    internal static async Task<bool> InstallAsync(CheckResult selected, Func<bool> safeToStage, CancellationToken cancellation)
    {
        if (selected.Current.StableFeedRegistered || selected.Offer is not { } expected || selected.Metadata is not { CanInstall: true } expectedInfo || !safeToStage())
            throw new InvalidOperationException("Updates require a current verified offer and a normal Windows desktop session.");
        var checkedAgain = await CheckAsync(cancellation);
        if (checkedAgain.Current != selected.Current || checkedAgain.Offer != expected || checkedAgain.Metadata != expectedInfo)
            throw new InvalidOperationException("The update changed. Check for updates again before installing.");

        // App-local temporary files, unique per attempt. A pre-existing name is a failure, never reused.
        cancellation.ThrowIfCancellationRequested();
        var folder = await ApplicationData.Current.TemporaryFolder.CreateFolderAsync("helios-update-" + Guid.NewGuid().ToString("N"), CreationCollisionOption.FailIfExists);
        string directory = folder.Path;
        string path = Path.Combine(directory, Path.GetFileName(expected.PackageUri.AbsolutePath));
        try
        {
            cancellation.ThrowIfCancellationRequested();
            await DownloadPackageAsync(expected.PackageUri, path, cancellation);
            // This lease verifies SHA-256/manifest/CMS from the same locked handle and denies writing or renaming the
            // staged source while Windows opens it for reading. If deployment requires incompatible sharing, fail closed.
            await using var package = await VerifiedUpdatePackage.OpenAsync(path, expected, expectedInfo, Identity, selected.Current.Publisher, selected.Current.SignerThumbprint, cancellation);
            cancellation.ThrowIfCancellationRequested();
            var installedAgain = await ReadInstalledAsync(cancellation);
            cancellation.ThrowIfCancellationRequested();
            if (installedAgain != selected.Current || !safeToStage())
                throw new InvalidOperationException("The desktop or installed version changed. Return to Windows and check again.");
            // Windows validates package signature, publisher trust, identity and registration. Deferred registration prevents
            // closing any running Helios process or replacing the package mid-session. In particular, never kill the guard.
            var manager = new PackageManager();
            var options = new AddPackageOptions
            {
                DeferRegistrationWhenPackagesAreInUse = true,
                ForceAppShutdown = false,
                ForceTargetAppShutdown = false,
                ForceUpdateFromAnyVersion = false,
                AllowUnsigned = false,
            };
            DeploymentResult result;
            try
            {
                result = await manager.AddPackageByUriAsync(package.SourceUri, options);
            }
            catch (Exception error) when (UpdatePolicy.IsDeploymentSharingViolation(error.HResult))
            {
                throw SharingFailure(error);
            }
            if (result.ExtendedErrorCode is { } extended && UpdatePolicy.IsDeploymentSharingViolation(extended.HResult))
                throw SharingFailure(extended);
            if (!string.IsNullOrWhiteSpace(result.ErrorText))
                throw new InvalidOperationException(result.ErrorText);
            return result.IsRegistered;
        }
        finally
        {
            // The read lease is disposed before cleanup. Do not recursively remove unexpected directory contents.
            try { File.Delete(path); Directory.Delete(directory, recursive: false); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException) { System.Diagnostics.Debug.WriteLine(error); }
        }
    }

    private static InvalidOperationException SharingFailure(Exception error) => new(
        $"Windows reported a file sharing or locking conflict while staging the verified update (0x{error.HResult:X8}). Helios kept its package read lock and did not attempt an unlocked retry.", error);

    private static async Task DownloadPackageAsync(Uri uri, string path, CancellationToken cancellation)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        timeout.CancelAfter(TimeSpan.FromMinutes(10));
        cancellation = timeout.Token;
        using var response = await OpenAsync(uri, cancellation);
        if (response.Content.Headers.ContentLength > VerifiedUpdatePackage.PackageLimit)
            throw new InvalidDataException("MSIX exceeds the update size limit.");
        await using var source = await response.Content.ReadAsStreamAsync(cancellation);
        await using var target = new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.None, 128 * 1024, FileOptions.Asynchronous | FileOptions.SequentialScan);
        byte[] buffer = new byte[128 * 1024];
        long length = 0;
        int read;
        while ((read = await source.ReadAsync(buffer, cancellation)) != 0)
        {
            length += read;
            if (length > VerifiedUpdatePackage.PackageLimit)
                throw new InvalidDataException("MSIX exceeds the update size limit.");
            await target.WriteAsync(buffer.AsMemory(0, read), cancellation);
        }
    }

    private static async Task<string> ReadTextAsync(Uri uri, CancellationToken cancellation)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        timeout.CancelAfter(TimeSpan.FromSeconds(30));
        cancellation = timeout.Token;
        using var response = await OpenAsync(uri, cancellation);
        if (response.Content.Headers.ContentLength > TextLimit)
            throw new InvalidDataException("Update metadata exceeds the size limit.");
        await using var source = await response.Content.ReadAsStreamAsync(cancellation);
        return await ReadTextStreamAsync(source, cancellation);
    }

    private static async Task<string> ReadSignerThumbprintAsync(Stream source, CancellationToken cancellation) =>
        UpdatePolicy.ReadSignerThumbprint(await ReadBytesAsync(source, cancellation));

    private static async Task<string> ReadTextStreamAsync(Stream source, CancellationToken cancellation)
    {
        using var target = new MemoryStream(await ReadBytesAsync(source, cancellation));
        using var reader = new StreamReader(target, new UTF8Encoding(false, true), detectEncodingFromByteOrderMarks: true);
        return reader.ReadToEnd();
    }

    private static async Task<byte[]> ReadBytesAsync(Stream source, CancellationToken cancellation)
    {
        using var target = new MemoryStream();
        byte[] buffer = new byte[16 * 1024];
        int read;
        while ((read = await source.ReadAsync(buffer, cancellation)) != 0)
        {
            if (target.Length + read > TextLimit)
                throw new InvalidDataException("Update metadata exceeds the size limit.");
            target.Write(buffer, 0, read);
        }
        return target.ToArray();
    }

    private static async Task<HttpResponseMessage> OpenAsync(Uri uri, CancellationToken cancellation)
    {
        // Metadata and asset locations are fixed by UpdatePolicy; only HTTPS redirects to GitHub's release CDN are accepted.
        for (int attempt = 0; attempt < 4; attempt++)
        {
            using var request = new HttpRequestMessage(HttpMethod.Get, uri);
            request.Headers.UserAgent.ParseAdd("Helios-Update/1.0");
            var response = await Http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, cancellation);
            if ((int)response.StatusCode is >= 300 and < 400)
            {
                Uri? next = response.Headers.Location;
                response.Dispose();
                if (next is null || !next.IsAbsoluteUri || next.Scheme != Uri.UriSchemeHttps || !next.IsDefaultPort || next.UserInfo.Length != 0
                    || next.Host is not ("release-assets.githubusercontent.com" or "objects.githubusercontent.com" or "github-releases.githubusercontent.com"))
                    throw new InvalidDataException("Unexpected update download redirect.");
                uri = next;
                continue;
            }
            if (!response.IsSuccessStatusCode)
            {
                var status = response.StatusCode;
                response.Dispose();
                if (status == HttpStatusCode.NotFound)
                    throw new InvalidOperationException("The published release or update asset is not available.");
                throw new HttpRequestException($"GitHub update check returned HTTP {(int)status}.");
            }
            return response;
        }
        throw new InvalidDataException("Too many update download redirects.");
    }
}
