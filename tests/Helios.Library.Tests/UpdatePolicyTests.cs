using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Security.Cryptography.Pkcs;
using System.Security.Cryptography.X509Certificates;
using Helios.Library;

namespace Helios.Library.Tests;

public sealed class UpdatePolicyTests
{
    private const string Identity = "KB01111.HeliosLauncher";
    private const string Publisher = "CN=Helios Launcher";
    private const string Thumb = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    private const string Hash = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    private static readonly Version Installed = new(0, 5, 32, 0);
    private static string Release(string tag, bool preview, bool draft = false, string? url = null,
        bool xboxAsset = false, bool promotionFeed = false, bool includeMetadata = true)
    {
        string number = tag[1..];
        string origin = $"https://github.com/KB01111/helios/releases/download/{tag}/";
        string Asset(string name, string? address = null) => $$"""{"name":"{{name}}","browser_download_url":"{{address ?? origin + name}}"}""";
        var assets = new List<string> { Asset($"Helios-Desktop-{number}-x64.msix", url) };
        if (xboxAsset) assets.Add(Asset($"Helios-Launcher-{number}-x64.msix"));
        if (includeMetadata) assets.Add(Asset("build-info.json"));
        if (!preview || promotionFeed) assets.Add(Asset("Helios-Desktop.appinstaller"));
        return $$"""{"tag_name":"{{tag}}","prerelease":{{preview.ToString().ToLowerInvariant()}},"draft":{{draft.ToString().ToLowerInvariant()}},"assets":[{{string.Join(',', assets)}}]}""";
    }
    private static string Metadata(string version = "0.5.33", bool throwaway = false, string thumb = Thumb, string channel = "Desktop") => $$"""
        {"version":"{{version}}","signer":{"subject":"{{Publisher}}","thumbprint":"{{thumb}}","throwaway":{{throwaway.ToString().ToLowerInvariant()}}},"packages":[{"file":"Helios-Desktop-{{version}}-x64.msix","channel":"{{channel}}","sha256":"{{Hash}}"}]}
        """;

    [Fact]
    public void Preview_release_cannot_cross_to_stable_or_downgrade()
    {
        var releases = $"[{Release("v0.5.31", true)},{Release("v0.6.1", false)},{Release("v0.5.34", true, draft: true)},{Release("v0.5.33", true)}]";
        var offer = UpdatePolicy.Latest(releases, Installed, preview: true, xbox: false);
        Assert.Equal(new Version(0, 5, 33, 0), offer!.Version);
        Assert.Null(UpdatePolicy.Latest($"[{Release("v0.5.32", true)}]", Installed, true, false));
    }

    [Fact]
    public void Asset_redirects_cannot_come_from_arbitrary_release_metadata()
    {
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.Latest($"[{Release("v0.5.33", true, url: "https://example.com/Helios.msix")}]", Installed, true, false));
    }

    [Fact]
    public void Throwaway_or_changed_preview_signers_require_manual_action()
    {
        var offer = UpdatePolicy.Latest($"[{Release("v0.5.33", true)}]", Installed, true, false)!;
        Assert.False(UpdatePolicy.VerifyMetadata(offer, Metadata(throwaway: true), Publisher, Thumb).CanInstall);
        Assert.False(UpdatePolicy.VerifyMetadata(offer, Metadata(thumb: new string('C', 40)), Publisher, Thumb).CanInstall);
        Assert.False(UpdatePolicy.VerifyMetadata(offer, Metadata(), Publisher, null).CanInstall);
        Assert.True(UpdatePolicy.VerifyMetadata(offer, Metadata(), Publisher, Thumb).CanInstall);
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyMetadata(offer, Metadata(channel: "Xbox"), Publisher, Thumb));
    }

    [Fact]
    public void Stable_feed_is_pinned_to_exact_desktop_identity_and_version()
    {
        var offer = UpdatePolicy.Latest($"[{Release("v0.5.33", false)}]", Installed, false, false)!;
        string xml = $"""
            <AppInstaller xmlns="http://schemas.microsoft.com/appx/appinstaller/2021" Version="0.5.33.0" Uri="{UpdatePolicy.StableFeed}">
              <MainPackage Name="{Identity}" Publisher="{Publisher}" Version="0.5.33.0" ProcessorArchitecture="x64" Uri="{offer.PackageUri}" />
              <UpdateSettings><OnLaunch HoursBetweenUpdateChecks="12" ShowPrompt="false" UpdateBlocksActivation="false"/><AutomaticBackgroundTask/><ForceUpdateFromAnyVersion>false</ForceUpdateFromAnyVersion></UpdateSettings>
            </AppInstaller>
            """;
        UpdatePolicy.VerifyStableFeed(xml, offer, Identity, Publisher);
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyStableFeed(xml.Replace("ProcessorArchitecture=\"x64\"", "ProcessorArchitecture=\"arm64\""), offer, Identity, Publisher));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyStableFeed(xml.Replace("FromAnyVersion>false", "FromAnyVersion>true"), offer, Identity, Publisher));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyStableFeed(xml.Replace("<UpdateSettings>", "<OptionalPackages/><UpdateSettings>"), offer, Identity, Publisher));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyStableFeed(xml.Replace(offer.PackageUri.ToString(), "https://example.com/bad.msix"), offer, Identity, Publisher));
    }

    [Fact]
    public void Package_manifest_prevents_mismatched_identity_version_architecture_or_variant()
    {
        var offer = UpdatePolicy.Latest($"[{Release("v0.5.33", true)}]", Installed, true, false)!;
        string xml = $"""
            <Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities">
              <Identity Name="{Identity}" Publisher="{Publisher}" Version="0.5.33.0" ProcessorArchitecture="x64" />
              <Capabilities />
            </Package>
            """;
        UpdatePolicy.VerifyPackageManifest(xml, offer, Identity, Publisher);
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyPackageManifest(xml.Replace(Identity, "Other.App"), offer, Identity, Publisher));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyPackageManifest(xml.Replace("0.5.33.0", "0.5.31.0"), offer, Identity, Publisher));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyPackageManifest(xml.Replace("x64", "arm64"), offer, Identity, Publisher));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyPackageManifest(xml.Replace("<Capabilities />", "<Capabilities><rescap:CustomCapability Name=\"Microsoft.appCategory.gamingHome\" /></Capabilities>"), offer, Identity, Publisher));
    }

    [Fact]
    public void Preview_signer_is_read_from_actual_cms_not_claimed_metadata()
    {
        using RSA rsa = RSA.Create(2048);
        var request = new CertificateRequest(Publisher, rsa, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
        using var certificate = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddDays(-1), DateTimeOffset.UtcNow.AddDays(1));
        var cms = new SignedCms(new ContentInfo("package signing content"u8.ToArray()));
        cms.ComputeSignature(new CmsSigner(certificate) { IncludeOption = X509IncludeOption.EndCertOnly });
        byte[] signature = [.. "PKCX"u8, .. cms.Encode()];
        Assert.Equal(certificate.Thumbprint, UpdatePolicy.ReadSignerThumbprint(signature));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.ReadSignerThumbprint(cms.Encode()));
        var altered = signature.ToArray();
        altered[^1] ^= 1;
        Assert.ThrowsAny<CryptographicException>(() => UpdatePolicy.ReadSignerThumbprint(altered));
    }

    [Fact]
    public void Standalone_install_channel_requires_exact_current_published_tag()
    {
        Assert.True(UpdatePolicy.CurrentIsPreview(Release("v0.5.32", true), Installed, false));
        Assert.False(UpdatePolicy.CurrentIsPreview(Release("v0.5.32", false), Installed, false));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.CurrentIsPreview(Release("v0.5.33", true), Installed, false));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.CurrentIsPreview(Release("v0.5.32", true, draft: true), Installed, false));
    }

    [Fact]
    public void Stable_latest_endpoint_cannot_silently_report_a_preview_as_up_to_date()
    {
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.Latest(Release("v0.5.33", true), Installed, false, false));
    }

    [Fact]
    public void Xbox_variant_recognizes_the_actual_manifest_capability_and_extension()
    {
        const string xml = """
            <Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:uap3="http://schemas.microsoft.com/appx/manifest/uap/windows10/3" xmlns:uap4="http://schemas.microsoft.com/appx/manifest/uap/windows10/4">
              <Applications><Application><Extensions><uap3:AppExtension Name="windows.gamingApp" /></Extensions></Application></Applications>
              <Capabilities><uap4:CustomCapability Name="Microsoft.appCategory.gamingHome_8wekyb3d8bbwe" /></Capabilities>
            </Package>
            """;
        Assert.True(UpdatePolicy.IsXboxManifest(xml));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.IsXboxManifest(xml.Replace("_8wekyb3d8bbwe", string.Empty)));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.IsXboxManifest(xml.Replace("<uap3:AppExtension Name=\"windows.gamingApp\" />", string.Empty)));
    }

    [Fact]
    public void Standalone_stable_also_requires_a_known_matching_actual_signer()
    {
        var offer = UpdatePolicy.Latest($"[{Release("v0.5.33", false)}]", Installed, false, false)!;
        Assert.False(UpdatePolicy.VerifyMetadata(offer, Metadata(), Publisher, null).CanInstall);
        Assert.False(UpdatePolicy.VerifyMetadata(offer, Metadata(thumb: new string('C', 40)), Publisher, Thumb).CanInstall);
        Assert.True(UpdatePolicy.VerifyMetadata(offer, Metadata(), Publisher, Thumb).CanInstall);
    }

    [Fact]
    public void Xbox_install_stays_preview_after_its_tag_is_promoted_and_xbox_asset_removed()
    {
        Assert.True(UpdatePolicy.CurrentIsPreview(Release("v0.5.32", false), Installed, xbox: true));
        Assert.False(UpdatePolicy.CurrentIsPreview(Release("v0.5.32", false), Installed, xbox: false));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.CurrentIsPreview(Release("v0.5.33", false), Installed, xbox: true));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.CurrentIsPreview(Release("v0.5.32", false, draft:true), Installed, xbox: true));
    }

    [Theory]
    [InlineData("null")]
    [InlineData("[]")]
    [InlineData("{")]
    [InlineData("{\"prerelease\":true,\"tag_name\":\"v0.5.32\"}")]
    [InlineData("{\"draft\":\"false\",\"prerelease\":true,\"tag_name\":\"v0.5.32\"}")]
    [InlineData("{\"draft\":false,\"tag_name\":\"v0.5.32\"}")]
    [InlineData("{\"draft\":false,\"prerelease\":null,\"tag_name\":\"v0.5.32\"}")]
    [InlineData("{\"draft\":false,\"prerelease\":true}")]
    [InlineData("{\"draft\":false,\"prerelease\":true,\"tag_name\":32}")]
    [InlineData("{\"draft\":true,\"draft\":false,\"prerelease\":true,\"tag_name\":\"v0.5.32\"}")]
    public void Malformed_current_release_has_a_policy_error_even_for_xbox(string json)
    {
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.CurrentIsPreview(json, Installed, xbox: false));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.CurrentIsPreview(json, Installed, xbox: true));
    }

    [Theory]
    [InlineData("false")]
    [InlineData("[null]")]
    [InlineData("[{\"draft\":false,\"prerelease\":true}]")]
    [InlineData("{\"draft\":false,\"prerelease\":true,\"tag_name\":null}")]
    [InlineData("[{\"draft\":false,\"prerelease\":true,\"tag_name\":\"v0.5.33\",\"assets\":{}}]")]
    [InlineData("[{\"draft\":false,\"prerelease\":true,\"tag_name\":\"v0.5.33\",\"assets\":[{\"name\":null}]}]")]
    [InlineData("[{\"draft\":false,\"prerelease\":true,\"tag_name\":\"v0.5.33\",\"assets\":[{\"name\":\"Helios-Desktop-0.5.33-x64.msix\"}]}]")]
    public void Malformed_release_list_or_asset_has_a_policy_error(string json)
    {
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.Latest(json, Installed, preview: true, xbox: false));
    }

    [Theory]
    [InlineData("{")]
    [InlineData("{}")]
    [InlineData("{\"version\":\"0.5.33\",\"signer\":null}")]
    [InlineData("{\"version\":\"0.5.33\",\"signer\":{\"thumbprint\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\",\"throwaway\":\"false\",\"subject\":\"CN=Helios Launcher\"}}")]
    public void Malformed_build_info_has_a_policy_error(string json)
    {
        var offer = UpdatePolicy.Latest(Release("v0.5.33", true), Installed, true, false)!;
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyMetadata(offer, json, Publisher, Thumb));
    }

    [Theory]
    [InlineData(unchecked((int)0x80070020), true)] // ERROR_SHARING_VIOLATION
    [InlineData(unchecked((int)0x80070021), true)] // ERROR_LOCK_VIOLATION
    [InlineData(unchecked((int)0x80073CF0), false)] // generic package-open failure
    [InlineData(unchecked((int)0x80070005), false)] // access denied
    [InlineData(0, false)]
    public void Deployment_sharing_diagnostics_do_not_label_other_failures_as_locks(int hresult, bool expected)
    {
        Assert.Equal(expected, UpdatePolicy.IsDeploymentSharingViolation(hresult));
    }

    [Theory]
    [InlineData(null)]
    [InlineData("")]
    [InlineData("  ")]
    public void Nonzero_extended_deployment_error_is_never_reported_as_staged(string? text)
    {
        var extended = new COMException("Unable to open package", unchecked((int)0x80073CF0));
        var failure = Assert.IsType<InvalidOperationException>(UpdatePolicy.DeploymentFailure(extended, text));
        Assert.Same(extended, failure.InnerException);
        Assert.Contains("0x80073CF0", failure.Message);
        Assert.Contains("Unable to open package", failure.Message);
    }

    [Fact]
    public void Deployment_error_text_is_preserved_and_success_has_no_failure()
    {
        var extended = new COMException("Extended reason", unchecked((int)0x80070005));
        var failure = Assert.IsType<InvalidOperationException>(UpdatePolicy.DeploymentFailure(extended, "Windows supplied error"));
        Assert.Equal("Windows supplied error", failure.Message);
        Assert.Same(extended, failure.InnerException);
        Assert.Equal("Text-only failure", UpdatePolicy.DeploymentFailure(null, "Text-only failure")!.Message);
        Assert.Null(UpdatePolicy.DeploymentFailure(null, null));
        Assert.Null(UpdatePolicy.DeploymentFailure(null, "  "));
        Assert.Null(UpdatePolicy.DeploymentFailure(new COMException("Success", 0), null));
        Assert.NotNull(UpdatePolicy.DeploymentFailure(new COMException("Unexpected nonzero result", 1), null));
    }

    [Theory]
    [InlineData(unchecked((int)0x80070020))]
    [InlineData(unchecked((int)0x80070021))]
    public void Deployment_sharing_error_keeps_locked_package_guidance(int hresult)
    {
        var extended = new COMException("Sharing failure", hresult);
        var failure = Assert.IsType<InvalidOperationException>(UpdatePolicy.DeploymentFailure(extended, "Windows supplied error"));
        Assert.Same(extended, failure.InnerException);
        Assert.Contains("read lock", failure.Message);
        Assert.Contains("did not attempt an unlocked retry", failure.Message);
    }

    [Fact]
    public void Xbox_preview_requires_launcher_asset_and_never_uses_desktop_asset()
    {
        string release = Release("v0.5.33", true);
        Assert.Null(UpdatePolicy.Latest(release, Installed, preview: true, xbox: true));
        var offer = UpdatePolicy.Latest(Release("v0.5.33", true, xboxAsset: true), Installed, preview: true, xbox: true)!;
        Assert.True(offer.Xbox);
        Assert.EndsWith("/Helios-Launcher-0.5.33-x64.msix", offer.PackageUri.AbsoluteUri);
        Assert.Null(UpdatePolicy.Latest($"[{Release("v0.6.1", false)}]", Installed, preview: true, xbox: true));
    }

    private static string PromotedMetadata(string version) => Metadata(version).Replace("\"version\":",
        "\"channel\":\"Desktop\",\"ci\":\"https://github.com/KB01111/helios/actions/runs/123\",\"run\":\"https://github.com/KB01111/helios/actions/runs/456\",\"sha\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"version\":");
    private static string XboxMetadata(string version) => Metadata(version, channel: "Xbox")
        .Replace($"Helios-Desktop-{version}-x64.msix", $"Helios-Launcher-{version}-x64.msix");

    [Fact]
    public void Preview_feed_marker_excludes_partial_promotion_before_prerelease_flag_changes()
    {
        string json = $"[{Release("v0.5.35", true, xboxAsset: true, promotionFeed: true)},{Release("v0.5.33", true, xboxAsset: true)}]";
        Assert.Equal(new Version(0, 5, 33, 0), UpdatePolicy.Latest(json, Installed, true, false)!.Version);
        Assert.Equal(new Version(0, 5, 33, 0), UpdatePolicy.Latest(json, Installed, true, true)!.Version);
    }

    [Fact]
    public async Task Partial_promotion_without_xbox_asset_does_not_block_older_xbox_preview()
    {
        string json = $"[{Release("v0.5.35", true)},{Release("v0.5.33", true, xboxAsset: true)}]";
        var requested = new List<Uri>();
        var selected = await UpdatePolicy.SelectPreviewAsync(json, Installed, xbox: true, Publisher, Thumb,
            uri => { requested.Add(uri); return Task.FromResult(XboxMetadata("0.5.33")); });
        Assert.Equal(new Version(0, 5, 33, 0), selected.Offer!.Version);
        Assert.True(selected.Metadata!.CanInstall);
        Assert.Contains("/v0.5.33/", Assert.Single(requested).AbsoluteUri);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Withdrawn_or_partially_promoted_stable_metadata_with_no_feed_is_not_preview(bool xbox)
    {
        string json = $"[{Release("v0.5.35", true, xboxAsset: xbox)},{Release("v0.5.33", true, xboxAsset: true)}]";
        var requested = new List<Uri>();
        var selected = await UpdatePolicy.SelectPreviewAsync(json, Installed, xbox, Publisher, Thumb, uri =>
        {
            requested.Add(uri);
            return Task.FromResult(uri.AbsoluteUri.Contains("/v0.5.35/") ? PromotedMetadata("0.5.35") : xbox ? XboxMetadata("0.5.33") : Metadata("0.5.33"));
        });
        Assert.Equal(new Version(0, 5, 33, 0), selected.Offer!.Version);
        Assert.True(selected.Metadata!.CanInstall);
        Assert.Equal(2, requested.Count);
        var promoted = UpdatePolicy.Latest(Release("v0.5.35", true, xboxAsset: xbox), Installed, preview: true, xbox: xbox)!;
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.VerifyMetadata(promoted, PromotedMetadata("0.5.35"), Publisher, Thumb));
    }

    [Fact]
    public async Task Selected_preview_security_failure_never_falls_back_to_older_candidate()
    {
        string json = $"[{Release("v0.5.35", true)},{Release("v0.5.33", true)}]";
        int calls = 0;
        await Assert.ThrowsAsync<InvalidDataException>(() => UpdatePolicy.SelectPreviewAsync(json, Installed, false, Publisher, Thumb,
            _ => { calls++; return Task.FromResult(Metadata("0.5.35").Replace(Hash, "invalid")); }));
        Assert.Equal(1, calls);
        calls = 0;
        var denied = await UpdatePolicy.SelectPreviewAsync(json, Installed, false, Publisher, Thumb,
            _ => { calls++; return Task.FromResult(Metadata("0.5.35", throwaway: true)); });
        Assert.Equal(new Version(0, 5, 35, 0), denied.Offer!.Version);
        Assert.False(denied.Metadata!.CanInstall);
        Assert.Equal(1, calls);
    }

    [Theory]
    [InlineData("Xbox")]
    [InlineData("Desktop")]
    public async Task Unknown_or_incomplete_promotion_marker_fails_closed(string marker)
    {
        string json = $"[{Release("v0.5.35", true)},{Release("v0.5.33", true)}]";
        int calls = 0;
        await Assert.ThrowsAsync<InvalidDataException>(() => UpdatePolicy.SelectPreviewAsync(json, Installed, false, Publisher, Thumb,
            _ => { calls++; return Task.FromResult(Metadata("0.5.35").Replace("\"version\":", $"\"channel\":\"{marker}\",\"version\":")); }));
        Assert.Equal(1, calls);
    }

    [Fact]
    public void Present_but_invalid_expected_asset_or_missing_metadata_never_falls_back()
    {
        string lower = Release("v0.5.33", true);
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.Latest($"[{Release("v0.5.35", true, url: "https://bad.example/file.msix")},{lower}]", Installed, true, false));
        Assert.Throws<InvalidDataException>(() => UpdatePolicy.Latest($"[{Release("v0.5.35", true, includeMetadata: false)},{lower}]", Installed, true, false));
    }

    [Theory]
    [InlineData("missing-channel")]
    [InlineData("bad-ci-url")]
    [InlineData("bad-hash")]
    [InlineData("throwaway")]
    public async Task Malformed_near_stable_promotion_shape_is_not_skipped_or_installable(string defect)
    {
        string invalid = defect switch
        {
            "missing-channel" => PromotedMetadata("0.5.35").Replace("{\"channel\":\"Desktop\",\"ci\":", "{\"ci\":", StringComparison.Ordinal),
            "bad-ci-url" => PromotedMetadata("0.5.35").Replace("https://github.com/KB01111/helios/actions/runs/123", "https://bad.example/123"),
            "bad-hash" => PromotedMetadata("0.5.35").Replace(Hash, "invalid"),
            _ => PromotedMetadata("0.5.35").Replace("\"throwaway\":false", "\"throwaway\":true"),
        };
        int calls = 0;
        string json = $"[{Release("v0.5.35", true)},{Release("v0.5.33", true)}]";
        await Assert.ThrowsAsync<InvalidDataException>(() => UpdatePolicy.SelectPreviewAsync(json, Installed, false, Publisher, Thumb,
            _ => { calls++; return Task.FromResult(invalid); }));
        Assert.Equal(1, calls);
    }
}
