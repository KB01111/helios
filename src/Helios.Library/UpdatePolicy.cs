using System.Security.Cryptography.Pkcs;
using System.Text.Json;
using System.Xml;
using System.Xml.Linq;

namespace Helios.Library;

public sealed record UpdateOffer(Version Version, bool Preview, bool Xbox, Uri PackageUri, Uri MetadataUri, Uri? FeedUri, Uri ReleaseUri);
public sealed record UpdateMetadata(bool CanInstall, string Sha256, string Thumbprint);

/// <summary>Fail-closed release/package policy. No remote URL supplied by metadata becomes an executable target.</summary>
public static class UpdatePolicy
{
    public const string StableFeed = "https://github.com/KB01111/helios/releases/latest/download/Helios-Desktop.appinstaller";
    public const string Api = "https://api.github.com/repos/KB01111/helios/releases";
    private const string Releases = "https://github.com/KB01111/helios/releases";
    private const string GamingCapability = "Microsoft.appCategory.gamingHome";
    private static readonly XNamespace PackageNs = "http://schemas.microsoft.com/appx/manifest/foundation/windows10";
    private static readonly XNamespace InstallerNs = "http://schemas.microsoft.com/appx/appinstaller/2021";

    /// <summary>For a standalone install, identify the stream by its exact published tag, not the latest release.
    /// Xbox is Preview-only even if the Desktop counterpart of its installed tag has since been promoted.</summary>
    public static bool CurrentIsPreview(string json, Version installed, bool xbox)
    {
        using var document = ParseJson(json);
        var (draft, preview, version) = ReadReleaseHeader(document.RootElement);
        if (draft || version != installed)
            throw Invalid("The installed version is not a published Helios release.");
        return xbox || preview;
    }

    /// <summary>Only a newer exact three-part tag in the current release stream; drafts and other streams never win.</summary>
    public static UpdateOffer? Latest(string json, Version installed, bool preview, bool xbox)
    {
        using var document = ParseJson(json);
        var root = document.RootElement;
        bool single = root.ValueKind == JsonValueKind.Object;
        if (!single && root.ValueKind != JsonValueKind.Array)
            throw Invalid("The release response is not a release object or array.");
        IEnumerable<JsonElement> releases = single ? [root] : root.EnumerateArray();
        JsonElement? best = null;
        Version version = installed;
        foreach (var release in releases)
        {
            var (draft, candidatePreview, candidateVersion) = ReadReleaseHeader(release);
            if (single && (draft || candidatePreview != preview || candidateVersion is null))
                throw Invalid("The latest release is not a published release in the installed stream.");
            if (draft || candidatePreview != preview)
                continue;
            if (candidateVersion is { } candidate && candidate > version)
                (best, version) = (release, candidate);
        }
        return best is { } found ? ReadOffer(found, version, preview, xbox) : null;
    }

    private static (bool Draft, bool Preview, Version? Version) ReadReleaseHeader(JsonElement release) =>
        (ReadBoolean(release, "draft"), ReadBoolean(release, "prerelease"), ReadVersion(ReadString(release, "tag_name")));

    private static Version? ReadVersion(string tag)
    {
        if (!tag.StartsWith('v') || !Version.TryParse(tag[1..], out var version)
            || version.Build < 0 || version.Revision != -1 || tag != $"v{version.ToString(3)}"
            || version.Major > ushort.MaxValue || version.Minor > ushort.MaxValue || version.Build > ushort.MaxValue)
            return null;
        return new Version(version.Major, version.Minor, version.Build, 0);
    }

    private static UpdateOffer ReadOffer(JsonElement release, Version version, bool preview, bool xbox)
    {
        if (xbox && !preview)
            throw Invalid("Stable releases never contain the Xbox package.");
        string number = version.ToString(3);
        string download = $"{Releases}/download/v{number}/";
        // Match the exact MSIX names produced by .github/workflows/release.yml and promote-stable.yml;
        // any release naming change must be made in lockstep. Do not silently accept an arbitrary asset instead.
        string package = $"Helios-{(xbox ? "Launcher" : "Desktop")}-{number}-x64.msix";
        Uri RequireAsset(string name)
        {
            var matches = ReadProperty(release, "assets", JsonValueKind.Array).EnumerateArray()
                .Where(asset => ReadString(asset, "name") == name).ToArray();
            if (matches.Length != 1 || ReadString(matches[0], "browser_download_url") != download + name)
                throw Invalid($"Release asset {name} is missing, duplicated or at an unexpected address.");
            return new Uri(download + name);
        }
        return new(version, preview, xbox, RequireAsset(package), RequireAsset("build-info.json"),
            preview ? null : RequireAsset("Helios-Desktop.appinstaller"), new Uri($"{Releases}/tag/v{number}"));
    }

    public static UpdateMetadata VerifyMetadata(UpdateOffer offer, string json, string publisher, string? installedThumbprint)
    {
        using var document = ParseJson(json);
        var root = document.RootElement;
        if (ReadString(root, "version") != offer.Version.ToString(3))
            throw Invalid("Build metadata names a different version.");
        var signer = ReadProperty(root, "signer", JsonValueKind.Object);
        string thumbprint = ReadString(signer, "thumbprint");
        bool throwaway = ReadBoolean(signer, "throwaway");
        if (ReadString(signer, "subject") != publisher || !Hex(thumbprint, 40))
            throw Invalid("Build metadata names an unexpected signing identity.");
        string packageName = Path.GetFileName(offer.PackageUri.AbsolutePath);
        var packages = ReadProperty(root, "packages", JsonValueKind.Array).EnumerateArray()
            .Where(item => ReadString(item, "file") == packageName).ToArray();
        if (packages.Length != 1 || ReadString(packages[0], "channel") != (offer.Xbox ? "Xbox" : "Desktop"))
            throw Invalid("Build metadata names a different package channel.");
        string hash = ReadString(packages[0], "sha256");
        if (!Hex(hash, 64))
            throw Invalid("Build metadata does not contain a valid package SHA-256.");
        // Every direct install needs a durable signer matching the actual installed signature. Metadata is only an admission
        // check; the downloaded CMS footprint and Windows package deployment independently check signature and trust.
        bool install = !throwaway && string.Equals(thumbprint, installedThumbprint, StringComparison.OrdinalIgnoreCase);
        return new(install, hash, thumbprint);
    }

    public static void VerifyStableFeed(string xml, UpdateOffer offer, string identity, string publisher)
    {
        if (offer.Preview || offer.Xbox || offer.FeedUri is null)
            throw Invalid("Only stable Desktop can use the stable feed.");
        XElement root = Parse(xml);
        string version = offer.Version.ToString(4);
        if (root.Name != InstallerNs + "AppInstaller" || !Attributes(root, ("Uri", StableFeed), ("Version", version)))
            throw Invalid("Unexpected stable feed identity or version.");
        var children = root.Elements().ToArray();
        if (children.Length != 2 || children[0].Name != InstallerNs + "MainPackage" || children[1].Name != InstallerNs + "UpdateSettings")
            throw Invalid("The stable feed must contain just the Desktop package and update settings.");
        var main = children[0];
        if (main.HasElements || !Attributes(main, ("Name", identity), ("Publisher", publisher), ("Version", version),
                ("ProcessorArchitecture", "x64"), ("Uri", offer.PackageUri.AbsoluteUri)))
            throw Invalid("Stable feed package does not match the offered Desktop release.");
        var settings = children[1];
        var policy = settings.Elements().ToArray();
        if (!Attributes(settings) || policy.Length != 3 || policy[0].Name != InstallerNs + "OnLaunch"
            || !Attributes(policy[0], ("HoursBetweenUpdateChecks", "12"), ("ShowPrompt", "false"), ("UpdateBlocksActivation", "false"))
            || policy[0].HasElements || policy[1].Name != InstallerNs + "AutomaticBackgroundTask" || !Attributes(policy[1]) || policy[1].HasElements
            || policy[2].Name != InstallerNs + "ForceUpdateFromAnyVersion" || !Attributes(policy[2]) || policy[2].HasElements || policy[2].Value != "false")
            throw Invalid("Stable feed update policy is unexpected or permits downgrades.");
    }

    public static void VerifyPackageManifest(string xml, UpdateOffer offer, string identity, string publisher)
    {
        XElement root = Parse(xml);
        var identities = root.Elements(PackageNs + "Identity").ToArray();
        if (root.Name != PackageNs + "Package" || identities.Length != 1
            || (string?)identities[0].Attribute("Name") != identity || (string?)identities[0].Attribute("Publisher") != publisher
            || (string?)identities[0].Attribute("Version") != offer.Version.ToString(4)
            || (string?)identities[0].Attribute("ProcessorArchitecture") != "x64" || IsXboxManifest(root) != offer.Xbox)
            throw Invalid("MSIX identity, version, architecture or Desktop/Xbox variant did not match the offered release.");
    }

    public static bool IsXboxManifest(string xml) => IsXboxManifest(Parse(xml));
    private static bool IsXboxManifest(XElement root)
    {
        if (root.Name != PackageNs + "Package")
            throw Invalid("Unexpected package manifest.");
        var capabilities = root.Descendants().Where(element => element.Name.LocalName == "CustomCapability"
            && ((string?)element.Attribute("Name"))?.StartsWith(GamingCapability, StringComparison.Ordinal) == true).ToArray();
        var extensions = root.Descendants().Where(element => element.Name.LocalName == "AppExtension"
            && (string?)element.Attribute("Name") == "windows.gamingApp").ToArray();
        if (capabilities.Length == 0 && extensions.Length == 0)
            return false;
        if (capabilities.Length != 1 || extensions.Length != 1
            || capabilities[0].Name != XName.Get("CustomCapability", "http://schemas.microsoft.com/appx/manifest/uap/windows10/4")
            || (string?)capabilities[0].Attribute("Name") != GamingCapability + "_8wekyb3d8bbwe"
            || extensions[0].Name != XName.Get("AppExtension", "http://schemas.microsoft.com/appx/manifest/uap/windows10/3"))
            throw Invalid("The Xbox capability and gaming-home extension disagree.");
        return true;
    }

    /// <summary>Identify the MSIX's primary PKCS#7 signer from the actual PKCX footprint. The CMS signed envelope is
    /// checked here; Windows deployment must still validate the complete package, certificate chain and trust.</summary>
    public static string ReadSignerThumbprint(byte[] raw)
    {
        if (raw.Length <= 4 || raw.Length > 2 * 1024 * 1024 || !raw.AsSpan(0, 4).SequenceEqual("PKCX"u8))
            throw Invalid("MSIX signature does not have the expected PKCX header or size.");
        var cms = new SignedCms();
        cms.Decode(raw[4..]);
        if (cms.SignerInfos.Count != 1 || cms.SignerInfos[0].Certificate is not { } certificate)
            throw Invalid("MSIX does not have exactly one identifiable primary signer.");
        using (certificate)
        {
            cms.CheckSignature(verifySignatureOnly: true);
            return certificate.Thumbprint;
        }
    }

    /// <summary>HRESULT_FROM_WIN32(ERROR_SHARING_VIOLATION/ERROR_LOCK_VIOLATION), not generic install failures.</summary>
    public static bool IsDeploymentSharingViolation(int hresult) => unchecked((uint)hresult) is 0x80070020u or 0x80070021u;

    /// <summary>A nonzero extended deployment result is a failure even without ErrorText. Never report a failed
    /// deployment as deferred merely because IsRegistered is false.</summary>
    public static InvalidOperationException? DeploymentFailure(Exception? extended, string? errorText)
    {
        if (extended is { HResult: not 0 })
        {
            if (IsDeploymentSharingViolation(extended.HResult))
                return new($"Windows reported a file sharing or locking conflict while staging the verified update (0x{extended.HResult:X8}). Helios kept its package read lock and did not attempt an unlocked retry.", extended);
            string message = string.IsNullOrWhiteSpace(errorText)
                ? $"Windows deployment reported error 0x{extended.HResult:X8}: {extended.Message}"
                : errorText;
            return new(message, extended);
        }
        return string.IsNullOrWhiteSpace(errorText) ? null : new InvalidOperationException(errorText);
    }

    private static JsonDocument ParseJson(string json)
    {
        try { return JsonDocument.Parse(json, new JsonDocumentOptions { AllowDuplicateProperties = false }); }
        catch (JsonException error) { throw new InvalidDataException("Update response contains malformed JSON.", error); }
    }

    private static JsonElement ReadProperty(JsonElement item, string name, JsonValueKind kind)
    {
        if (item.ValueKind != JsonValueKind.Object || !item.TryGetProperty(name, out var value) || value.ValueKind != kind)
            throw Invalid($"Update response field '{name}' is missing or is not a {kind}.");
        return value;
    }

    private static string ReadString(JsonElement item, string name) => ReadProperty(item, name, JsonValueKind.String).GetString()!;

    private static bool ReadBoolean(JsonElement item, string name)
    {
        if (item.ValueKind != JsonValueKind.Object || !item.TryGetProperty(name, out var value)
            || value.ValueKind is not (JsonValueKind.True or JsonValueKind.False))
            throw Invalid($"Update response field '{name}' is missing or is not a Boolean.");
        return value.GetBoolean();
    }

    private static XElement Parse(string xml)
    {
        using var reader = XmlReader.Create(new StringReader(xml), new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, MaxCharactersInDocument = 1024 * 1024 });
        return XElement.Load(reader);
    }
    private static bool Attributes(XElement element, params (string Name, string Value)[] expected) =>
        element.Attributes().Count(attribute => !attribute.IsNamespaceDeclaration) == expected.Length
        && expected.All(item => (string?)element.Attribute(item.Name) == item.Value);
    private static bool Hex(string? value, int length) => value?.Length == length && value.All(Uri.IsHexDigit);
    private static InvalidDataException Invalid(string message) => new(message);
}
