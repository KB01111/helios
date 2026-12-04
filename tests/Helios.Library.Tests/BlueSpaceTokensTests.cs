using System.Globalization;
using System.Text.Json.Nodes;
using System.Xml.Linq;

namespace Helios.Library.Tests;

/// <summary>
/// The hub's tokens and App.xaml must match the canonical schema (which the Rust theme crate's tests also check), so
/// the WinUI hub and the GPUI shell paint with identical colors, radii and type.
/// </summary>
public sealed class BlueSpaceTokensTests
{
    private static readonly XNamespace X = "http://schemas.microsoft.com/winfx/2006/xaml";

    private static string RepoRoot()
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (directory is not null && !File.Exists(Path.Combine(directory.FullName, "Helios.slnx")))
            directory = directory.Parent;
        return directory?.FullName ?? throw new InvalidOperationException("Helios.slnx not found above the test output.");
    }

    private static JsonNode Schema() =>
        JsonNode.Parse(File.ReadAllText(Path.Combine(RepoRoot(), "sdk", "schemas", "helios-theme.schema.json")))!;

    private static string ColorDefault(string token) =>
        (string)Schema()["properties"]!["color"]!["properties"]![token]!["default"]!;

    private static double MetricDefault(string group, string token) =>
        (double)Schema()["properties"]![group]!["properties"]![token]!["default"]!;

    [Theory]
    [InlineData("accent", BlueSpaceTokens.Accent)]
    [InlineData("accentBright", BlueSpaceTokens.AccentBright)]
    [InlineData("accentGlow", BlueSpaceTokens.AccentGlow)]
    [InlineData("glassBase", BlueSpaceTokens.GlassBase)]
    [InlineData("glassElevated", BlueSpaceTokens.GlassElevated)]
    [InlineData("hairline", BlueSpaceTokens.Hairline)]
    [InlineData("hairlineHover", BlueSpaceTokens.HairlineHover)]
    [InlineData("divider", BlueSpaceTokens.Divider)]
    [InlineData("catchlight", BlueSpaceTokens.Catchlight)]
    [InlineData("shadow", BlueSpaceTokens.Shadow)]
    [InlineData("textPrimary", BlueSpaceTokens.TextPrimary)]
    [InlineData("textSecondary", BlueSpaceTokens.TextSecondary)]
    [InlineData("textBody", BlueSpaceTokens.TextBody)]
    [InlineData("good", BlueSpaceTokens.Good)]
    [InlineData("warn", BlueSpaceTokens.Warn)]
    [InlineData("bad", BlueSpaceTokens.Bad)]
    [InlineData("sleep", BlueSpaceTokens.Sleep)]
    [InlineData("wallpaperTop", BlueSpaceTokens.WallpaperTop)]
    [InlineData("wallpaperBottom", BlueSpaceTokens.WallpaperBottom)]
    [InlineData("nebula", BlueSpaceTokens.Nebula)]
    public void Colors_MatchTheSchema(string token, string value) =>
        Assert.Equal(value, ColorDefault(token));

    [Fact]
    public void Metrics_AndType_MatchTheSchema()
    {
        Assert.Equal(BlueSpaceTokens.WidgetRadius, MetricDefault("metrics", "cardRadius"));
        Assert.Equal(BlueSpaceTokens.ControlRadius, MetricDefault("metrics", "controlRadius"));
        Assert.Equal(BlueSpaceTokens.PopoverRadius, MetricDefault("metrics", "popoverRadius"));
        Assert.Equal(BlueSpaceTokens.WidgetCell, MetricDefault("metrics", "widgetCell"));
        Assert.Equal(BlueSpaceTokens.WidgetGap, MetricDefault("metrics", "cardGap"));
        Assert.Equal(BlueSpaceTokens.WidgetPadding, MetricDefault("metrics", "cardPadding"));
        Assert.Equal(BlueSpaceTokens.TopBarHeight, MetricDefault("metrics", "topBarHeight"));
        Assert.Equal(BlueSpaceTokens.DockHeight, MetricDefault("metrics", "dockHeight"));
        Assert.Equal(BlueSpaceTokens.TypeBody, MetricDefault("type", "body"));
        Assert.Equal(BlueSpaceTokens.TypeLabel, MetricDefault("type", "label"));
        Assert.Equal(BlueSpaceTokens.TypeHeadline, MetricDefault("type", "headline"));
        Assert.Equal(BlueSpaceTokens.TypeClock, MetricDefault("type", "clock"));
        var fonts = Schema()["properties"]!["font"]!["properties"]!;
        Assert.Equal(BlueSpaceTokens.FontUi, (string)fonts["ui"]!["default"]!);
        Assert.Equal(BlueSpaceTokens.FontMono, (string)fonts["mono"]!["default"]!);
        Assert.Equal(BlueSpaceTokens.ThemeName, (string)Schema()["properties"]!["name"]!["default"]!);
    }

    [Fact]
    public void Radii_FollowTheDesktopScale()
    {
        Assert.Equal(8, BlueSpaceTokens.ControlRadius);
        Assert.InRange(BlueSpaceTokens.WidgetRadius, 12, 14);
        Assert.Equal(16, BlueSpaceTokens.PopoverRadius);
        Assert.Equal(1, BlueSpaceTokens.BorderWidth);
        Assert.InRange(BlueSpaceTokens.TopBarHeight, 28, 32);
    }

    private static XElement AppXaml() => XDocument.Load(Path.Combine(RepoRoot(), "src", "Helios.Launcher", "App.xaml")).Root!;

    private static XElement DarkDictionary(XElement root) => root.Descendants()
        .Where(element => element.Name.LocalName == "ResourceDictionary" && (string?)element.Attribute(X + "Key") == "Dark")
        .Last(); // The app's own dark dictionary; the first is the WinUI accent overrides.

    private static string Brush(XElement dictionary, string key) =>
        (string)dictionary.Elements().Single(element => (string?)element.Attribute(X + "Key") == key).Attribute("Color")!;

    [Theory]
    [InlineData("HeliosBase", BlueSpaceTokens.WallpaperTop)]
    [InlineData("HeliosAccent", BlueSpaceTokens.Accent)]
    [InlineData("HeliosIslandFill", BlueSpaceTokens.GlassBase)]
    [InlineData("HeliosWidgetFill", BlueSpaceTokens.GlassBase)]
    [InlineData("HeliosCard", BlueSpaceTokens.GlassBase)]
    [InlineData("HeliosPanel", BlueSpaceTokens.GlassElevated)]
    [InlineData("HeliosWidgetEdge", BlueSpaceTokens.Hairline)]
    [InlineData("HeliosShellEdge", BlueSpaceTokens.Hairline)]
    [InlineData("HeliosWidgetEdgeHover", BlueSpaceTokens.HairlineHover)]
    [InlineData("HeliosShellOutline", BlueSpaceTokens.HairlineHover)]
    [InlineData("HeliosMuted", BlueSpaceTokens.TextSecondary)]
    public void AppXamlDarkBrushes_UseTheTokens(string key, string token) =>
        Assert.Equal(BlueSpaceTokens.ToXaml(token), Brush(DarkDictionary(AppXaml()), key), ignoreCase: true);

    [Fact]
    public void AppXamlAccentBrushes_AreDerivedFromTheDefaultAccent()
    {
        var dark = DarkDictionary(AppXaml());
        var accent = BlueSpaceTokens.Rgb(ConsoleTheme.DefaultAccent);
        var text = ConsoleTheme.ReadableOnBase(accent);
        Assert.Equal($"#{text.R:X2}{text.G:X2}{text.B:X2}", Brush(dark, "HeliosAccentText"), ignoreCase: true);
        string onAccent = ConsoleTheme.PrefersDarkText(accent) ? BlueSpaceTokens.WallpaperTop : "#FFFFFF";
        Assert.Equal(onAccent, Brush(dark, "HeliosOnAccent"), ignoreCase: true);
        // The WinUI accent overrides wear the same accent.
        var overrides = AppXaml().Descendants()
            .First(element => element.Name.LocalName == "ResourceDictionary" && (string?)element.Attribute(X + "Key") == "Dark");
        Assert.Equal(ConsoleTheme.DefaultAccent, Brush(overrides, "AccentFillColorDefaultBrush"), ignoreCase: true);
    }

    [Theory]
    [InlineData("HeliosWidget", "HeliosWidgetRadius")]
    [InlineData("HeliosIsland", "HeliosPopoverRadius")]
    [InlineData("HeliosWidgetAction", "HeliosControlRadius")]
    [InlineData("HeliosControlTile", "HeliosControlRadius")]
    [InlineData("HeliosDockButton", "HeliosControlRadius")]
    [InlineData("HeliosShellAction", "HeliosControlRadius")]
    public void DesktopStyles_UseTheSharedRadii(string style, string radius)
    {
        var root = AppXaml();
        var element = root.Descendants().Single(e => e.Name.LocalName == "Style" && (string?)e.Attribute(X + "Key") == style);
        var setter = element.Elements().Single(e => (string?)e.Attribute("Property") == "CornerRadius");
        Assert.Equal($"{{StaticResource {radius}}}", (string)setter.Attribute("Value")!);
        var value = root.Descendants().Single(e => e.Name.LocalName == "CornerRadius" && (string?)e.Attribute(X + "Key") == radius);
        double expected = radius switch
        {
            "HeliosWidgetRadius" => BlueSpaceTokens.WidgetRadius,
            "HeliosPopoverRadius" => BlueSpaceTokens.PopoverRadius,
            _ => BlueSpaceTokens.ControlRadius,
        };
        Assert.Equal(expected, double.Parse(value.Value, CultureInfo.InvariantCulture));
    }

    [Fact]
    public void AppXamlFonts_AreInterAndJetBrainsMono()
    {
        var fonts = AppXaml().Descendants().Where(e => e.Name.LocalName == "FontFamily")
            .ToDictionary(e => (string)e.Attribute(X + "Key")!, e => e.Value);
        Assert.Contains($"#{BlueSpaceTokens.FontUi},", fonts["HeliosFontUi"]);
        Assert.Contains($"#{BlueSpaceTokens.FontMono},", fonts["HeliosFontMono"]);
        foreach (string file in fonts.Values.Select(value => value.Split('#')[0].Replace("ms-appx:///Assets/Fonts/", "")))
            Assert.True(File.Exists(Path.Combine(RepoRoot(), "native", "shell", "helios-gpui-shell", "assets", "fonts", file)), file);
    }

    [Fact]
    public void ToXaml_MovesAlphaToTheFront()
    {
        Assert.Equal("#A80A1224", BlueSpaceTokens.ToXaml("#0A1224A8"));
        Assert.Equal("#3B82F6", BlueSpaceTokens.ToXaml("#3B82F6"));
        Assert.Equal((10, 18, 36), BlueSpaceTokens.Rgb("#0A1224A8"));
    }

    [Fact]
    public void AmbientColors_StayBlueSpaceOnTheWorkDesktop()
    {
        IReadOnlyList<(byte R, byte G, byte B)> art = [(220, 40, 40), (250, 200, 30)];
        Assert.Same(BlueSpaceTokens.AmbientPalette, BlueSpaceTokens.AmbientColors(workDesktop: true, art, "#FF7A9C"));
        Assert.Same(art, BlueSpaceTokens.AmbientColors(workDesktop: false, art, "#FF7A9C"));
        Assert.Equal([(255, 122, 156)], BlueSpaceTokens.AmbientColors(workDesktop: false, [], "#FF7A9C"));
        Assert.All(BlueSpaceTokens.AmbientPalette, color => Assert.True(color.B > color.R, "Blue Space hues are blue-led"));
    }
}
