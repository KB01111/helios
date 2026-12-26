using System.IO.Compression;
using System.Security.Cryptography;
using System.Text;

namespace Helios.Library;

/// <summary>A checked local MSIX and its live read lease. On Windows the share mode permits the deployment service to
/// read the file, but denies concurrent writes and deletion/rename until the lease is disposed. Hold it across the
/// entire asynchronous deployment handoff; do not unlock or reopen the path for a retry.</summary>
public sealed class VerifiedUpdatePackage : IAsyncDisposable
{
    public const long PackageLimit = 2L * 1024 * 1024 * 1024;
    private const int FootprintLimit = 2 * 1024 * 1024;
    private readonly FileStream _file;
    private readonly Uri _sourceUri;

    private VerifiedUpdatePackage(FileStream file, string path)
    {
        _file = file;
        _sourceUri = new Uri(path);
    }

    public Uri SourceUri
    {
        get
        {
            ObjectDisposedException.ThrowIf(_file.SafeFileHandle.IsClosed, this);
            return _sourceUri;
        }
    }

    public static async Task<VerifiedUpdatePackage> OpenAsync(string path, UpdateOffer offer, UpdateMetadata metadata,
        string identity, string publisher, string? installedThumbprint, CancellationToken cancellation)
    {
        cancellation.ThrowIfCancellationRequested();
        if (!metadata.CanInstall || !string.Equals(metadata.Thumbprint, installedThumbprint, StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("MSIX signing certificate does not match the installed package.");
        path = Path.GetFullPath(path);
        // The staging directory is uniquely created under the app's local temporary folder. Reject an unexpected
        // reparse point at the immediate path; the lease is not a sandbox against another same-account process.
        var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 128 * 1024, FileOptions.Asynchronous);
        try
        {
            if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0
                || (File.GetAttributes(Path.GetDirectoryName(path)!) & FileAttributes.ReparsePoint) != 0)
                throw new InvalidDataException("Unexpected update staging reparse point.");
            if (file.Length <= 0 || file.Length > PackageLimit)
                throw new InvalidDataException("MSIX exceeds the update size limit or is empty.");
            // Hash the *locked local bytes*, not just the network stream or an earlier handle. Rewind the very same
            // handle to inspect the manifest and CMS, then leave it open when the ZIP reader is disposed.
            string hash = Convert.ToHexString(await SHA256.HashDataAsync(file, cancellation));
            if (!string.Equals(hash, metadata.Sha256, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException("MSIX SHA-256 does not match the release metadata.");
            file.Position = 0;
            using (var archive = new ZipArchive(file, ZipArchiveMode.Read, leaveOpen: true))
            {
                byte[] manifest = await ReadFootprintAsync(archive, "AppxManifest.xml", cancellation);
                using var reader = new StreamReader(new MemoryStream(manifest), new UTF8Encoding(false, true), detectEncodingFromByteOrderMarks: true);
                UpdatePolicy.VerifyPackageManifest(reader.ReadToEnd(), offer, identity, publisher);
                string signer = UpdatePolicy.ReadSignerThumbprint(await ReadFootprintAsync(archive, "AppxSignature.p7x", cancellation));
                if (!string.Equals(signer, metadata.Thumbprint, StringComparison.OrdinalIgnoreCase)
                    || !string.Equals(signer, installedThumbprint, StringComparison.OrdinalIgnoreCase))
                    throw new InvalidDataException("MSIX signing certificate does not match the installed package.");
            }
            cancellation.ThrowIfCancellationRequested();
            return new VerifiedUpdatePackage(file, path);
        }
        catch
        {
            await file.DisposeAsync();
            throw;
        }
    }

    private static async Task<byte[]> ReadFootprintAsync(ZipArchive archive, string name, CancellationToken cancellation)
    {
        var matches = archive.Entries.Where(entry => entry.FullName.Equals(name, StringComparison.OrdinalIgnoreCase)).ToArray();
        if (matches.Length != 1 || matches[0].Length > FootprintLimit)
            throw new InvalidDataException($"MSIX {name} missing, duplicated or too large.");
        using var source = matches[0].Open();
        using var target = new MemoryStream();
        byte[] buffer = new byte[16 * 1024];
        int read;
        while ((read = await source.ReadAsync(buffer, cancellation)) != 0)
        {
            if (target.Length + read > FootprintLimit)
                throw new InvalidDataException($"MSIX {name} exceeds the size limit.");
            target.Write(buffer, 0, read);
        }
        return target.ToArray();
    }

    public ValueTask DisposeAsync() => _file.DisposeAsync();
}
