using System.Text.Json.Nodes;

namespace Helios.Library.Tests;

/// <summary>
/// Ink (the default) and Blue Space as the hub paints them must match the schema the Rust theme crate checks, and
/// App.xaml's dark surface brushes must be Ink, so the hub and the GPUI shell agree before any theme.json loads.
/// </summary>
public sealed class DesktopPaletteTests
{
    private static JsonNode Schema() => BlueSpaceTokensTests.Schema();

    private static IEnumerable<(string Token, Func<DesktopPalette, string> Read)> Tokens() =>
    [
        ("glassBase", p => p.GlassBase), ("glassElevated", p => p.GlassElevated), ("tileRest", p => p.TileRest),
        ("hairline", p => p.Hairline), ("hairlineHover", p => p.HairlineHover), ("divider", p => p.Divider),
        ("catchlight", p => p.Catchlight), ("shadow", p => p.Shadow), ("textPrimary", p => p.TextPrimary),
        ("textSecondary", p => p.TextSecondary), ("textBody", p => p.TextBody), ("wallpaperTop", p => p.WallpaperTop),
        ("wallpaperBottom", p => p.WallpaperBottom), ("nebula", p => p.Nebula),
    ];

    [Fact]
    public void Ink_IsTheSchemaDefault()
    {
        var schema = Schema();
        Assert.Equal(DesktopPalette.InkName, (string)schema["properties"]!["name"]!["default"]!);
        foreach (var (token, read) in Tokens())
            Assert.Equal((string)schema["properties"]!["color"]!["properties"]![token]!["default"]!, read(DesktopPalette.Ink));
    }

    [Fact]
    public void BlueSpace_MatchesTheSchemaPreset()
    {
        var preset = Schema()["x-presets"]!["Blue Space"]!["color"]!;
        foreach (var (token, read) in Tokens())
            Assert.Equal((string)preset[token]!, read(DesktopPalette.BlueSpace));
        // The hover lift is the hub's own token: what App.xaml painted before Ink was the default.
        Assert.Equal("#101A30B8", DesktopPalette.BlueSpace.GlassLifted);
    }

    [Fact]
    public void AppXamlDarkBrushes_AreInk()
    {
        var dark = BlueSpaceTokensTests.DarkDictionary(BlueSpaceTokensTests.AppXaml());
        var ink = DesktopPalette.Ink;
        (string Key, string Token)[] brushes =
        [
            ("HeliosBase", ink.WallpaperTop), ("HeliosIslandFill", ink.GlassBase), ("HeliosWidgetFill", ink.GlassBase),
            ("HeliosCard", ink.GlassBase), ("HeliosNightFill", ink.GlassBase), ("HeliosPanel", ink.GlassElevated),
            ("HeliosWidgetEdge", ink.Hairline), ("HeliosShellEdge", ink.Hairline), ("HeliosWidgetEdgeHover", ink.HairlineHover),
            ("HeliosShellOutline", ink.HairlineHover), ("HeliosChip", ink.Divider), ("HeliosMuted", ink.TextSecondary),
            ("HeliosWidgetFillHover", ink.GlassLifted), ("HeliosArtwork", ink.TileRest[..7]),
        ];
        foreach (var (key, token) in brushes)
            Assert.Equal(BlueSpaceTokens.ToXaml(token), BlueSpaceTokensTests.Brush(dark, key), ignoreCase: true);
    }

    [Theory]
    [InlineData(null, DesktopPalette.InkName)]
    [InlineData("Ink", DesktopPalette.InkName)]
    [InlineData(" blue space ", DesktopPalette.BlueSpaceName)]
    [InlineData("Blue Space", DesktopPalette.BlueSpaceName)]
    [InlineData("Mine", DesktopPalette.InkName)]
    public void For_FollowsTheShellsPresetRule(string? name, string expected) =>
        Assert.Equal(expected, DesktopPalette.For(name).Name);

    [Fact]
    public void AmbientColors_StayInThePaletteOnTheWorkDesktop()
    {
        IReadOnlyList<(byte R, byte G, byte B)> art = [(220, 40, 40), (250, 200, 30)];
        foreach (var palette in DesktopPalette.Presets)
        {
            Assert.Same(palette.Ambient, palette.AmbientColors(workDesktop: true, art, "#FF7A9C"));
            Assert.Same(art, palette.AmbientColors(workDesktop: false, art, "#FF7A9C"));
            Assert.Equal([(255, 122, 156)], palette.AmbientColors(workDesktop: false, [], "#FF7A9C"));
        }
        Assert.All(DesktopPalette.BlueSpace.Ambient, color => Assert.True(color.B > color.R, "Blue Space hues are blue-led"));
        // Ink lights the desktop with the accent and neutrals only: no second hue.
        Assert.All(DesktopPalette.Ink.Ambient.Skip(1), color => Assert.InRange(Math.Max(color.R, Math.Max(color.G, color.B)) - Math.Min(color.R, Math.Min(color.G, color.B)), 0, 12));
    }
}
