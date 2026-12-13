using System.Text.Json.Nodes;

namespace Helios.Library.Tests;

/// <summary>
/// PixelPerch (the default), Ink and Blue Space as the hub paints them must match the schema the Rust theme crate
/// checks, and App.xaml's dark surface brushes must be PixelPerch, so the hub and the GPUI shell agree before any
/// theme.json loads.
/// </summary>
public sealed class DesktopPaletteTests
{
    private static JsonNode Schema() => BlueSpaceTokensTests.Schema();

    private static IEnumerable<(string Token, Func<DesktopPalette, string> Read)> Tokens() =>
    [
        ("surfaceMatte", p => p.SurfaceMatte), ("glassBase", p => p.GlassBase),
        ("glassElevated", p => p.GlassElevated), ("tileRest", p => p.TileRest),
        ("hairline", p => p.Hairline), ("hairlineHover", p => p.HairlineHover), ("divider", p => p.Divider),
        ("catchlight", p => p.Catchlight), ("shadow", p => p.Shadow), ("textPrimary", p => p.TextPrimary),
        ("textSecondary", p => p.TextSecondary), ("textBody", p => p.TextBody), ("wallpaperTop", p => p.WallpaperTop),
        ("wallpaperBottom", p => p.WallpaperBottom), ("nebula", p => p.Nebula),
    ];

    [Fact]
    public void PixelPerch_IsTheSchemaDefault()
    {
        var schema = Schema();
        Assert.Equal(DesktopPalette.PixelPerchName, (string)schema["properties"]!["name"]!["default"]!);
        foreach (var (token, read) in Tokens())
            Assert.Equal((string)schema["properties"]!["color"]!["properties"]![token]!["default"]!, read(DesktopPalette.PixelPerch));
    }

    [Fact]
    public void Ink_MatchesTheSchemaPreset()
    {
        var preset = Schema()["x-presets"]!["Ink"]!["color"]!;
        foreach (var (token, read) in Tokens())
            Assert.Equal((string)preset[token]!, read(DesktopPalette.Ink));
        Assert.Equal("#1A1A1AE6", DesktopPalette.Ink.GlassLifted);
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
    public void AppXamlDarkBrushes_ArePixelPerch()
    {
        var dark = BlueSpaceTokensTests.DarkDictionary(BlueSpaceTokensTests.AppXaml());
        var ink = DesktopPalette.PixelPerch;
        (string Key, string Token)[] brushes =
        [
            ("HeliosBase", ink.WallpaperTop), ("HeliosIslandFill", ink.GlassBase), ("HeliosWidgetFill", ink.SurfaceMatte),
            ("HeliosCard", ink.SurfaceMatte), ("HeliosNightFill", ink.SurfaceMatte), ("HeliosPanel", ink.GlassElevated),
            ("HeliosWidgetEdge", ink.Hairline), ("HeliosShellEdge", ink.Hairline), ("HeliosWidgetEdgeHover", ink.HairlineHover),
            ("HeliosShellOutline", ink.HairlineHover), ("HeliosChip", ink.Divider), ("HeliosMuted", ink.TextSecondary),
            ("HeliosTextPrimary", ink.TextPrimary), ("HeliosTextBody", ink.TextBody),
            ("HeliosWidgetFillHover", ink.MatteHover), ("HeliosArtwork", ink.TileRest[..7]),
        ];
        foreach (var (key, token) in brushes)
            Assert.Equal(BlueSpaceTokens.ToXaml(token), BlueSpaceTokensTests.Brush(dark, key), ignoreCase: true);
    }

    [Theory]
    [InlineData(null, DesktopPalette.PixelPerchName)]
    [InlineData(" pixelperch ", DesktopPalette.PixelPerchName)]
    [InlineData("Ink", DesktopPalette.InkName)]
    [InlineData(" blue space ", DesktopPalette.BlueSpaceName)]
    [InlineData("Blue Space", DesktopPalette.BlueSpaceName)]
    [InlineData("Mine", DesktopPalette.PixelPerchName)]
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
        // Ink lights the desktop with neutrals only: the blue accent is kept for state.
        Assert.All(DesktopPalette.Ink.Ambient, color => Assert.InRange(Math.Max(color.R, Math.Max(color.G, color.B)) - Math.Min(color.R, Math.Min(color.G, color.B)), 0, 12));
    }
}

/// <summary>
/// Ink Glass, the switcher's material: built from the palette, accent only for state, readable over anything, solid
/// with Transparency effects off and system colors in a contrast theme.
/// </summary>
public sealed class InkGlassTests
{
    private static readonly GlassColor Accent = GlassColor.From(BlueSpaceTokens.Accent);

    private static SwitcherSurface Surface(DesktopPalette palette, bool glass = true, bool glow = true, bool shadows = true) =>
        InkGlass.Switcher(palette, Accent, glass, glow, shadows);

    private static IEnumerable<(string Name, GlassColor Color)> Idle(SwitcherSurface s) =>
    [
        (nameof(s.PlateLit), s.PlateLit), (nameof(s.PlateBody), s.PlateBody), (nameof(s.PlateEdge), s.PlateEdge),
        (nameof(s.ReflexLit), s.ReflexLit), (nameof(s.ReflexBody), s.ReflexBody), (nameof(s.ReflexFade), s.ReflexFade),
        (nameof(s.Hub), s.Hub), (nameof(s.Track), s.Track), (nameof(s.ChipRest), s.ChipRest),
        (nameof(s.ChipFocused), s.ChipFocused), (nameof(s.ChipEdge), s.ChipEdge), (nameof(s.ChipEdgeHover), s.ChipEdgeHover),
        (nameof(s.Text), s.Text), (nameof(s.TextSecondary), s.TextSecondary), (nameof(s.CaptionFill), s.CaptionFill),
        (nameof(s.CaptionEdgeLit), s.CaptionEdgeLit), (nameof(s.CaptionEdge), s.CaptionEdge),
        (nameof(s.FrameFill), s.FrameFill), (nameof(s.FrameEdge), s.FrameEdge), (nameof(s.Scrim), s.Scrim),
    ];

    private static IEnumerable<GlassColor> Fills(SwitcherSurface s) =>
        [s.PlateLit, s.PlateBody, s.PlateEdge, s.ChipRest, s.ChipFocused, s.CaptionFill, s.FrameFill];

    [Fact]
    public void Accent_MarksOnlyTheFocusedState()
    {
        foreach (var palette in DesktopPalette.Presets)
        {
            var surface = Surface(palette);
            foreach (var (name, color) in Idle(surface))
                Assert.False(color.SameHue(Accent), $"{palette.Name}: {name} is idle and must not take the accent");
            Assert.True(surface.ChipEdgeFocused.SameHue(Accent));
            Assert.True(surface.Detent.SameHue(Accent));
            // The halo flashes on a step and settles to nothing: the accent never glows constantly.
            Assert.Equal(0, surface.HaloRest);
            Assert.InRange(surface.HaloStep, .1f, .6f);
        }
    }

    [Fact]
    public void Ink_IsMatteNearBlackWithWarmWhiteType()
    {
        var ink = Surface(DesktopPalette.Ink);
        Assert.All(Fills(ink), fill => Assert.InRange(Math.Max(fill.R, Math.Max(fill.G, fill.B)), 0, 0x20));
        Assert.True(ink.Text.R > ink.Text.B, "Ink type is warm, not blue-white");
        Assert.True(ink.ReflexLit.SameHue(ink.Text), "the edge reflex is the warm white of the type");
        Assert.NotEqual(Surface(DesktopPalette.BlueSpace).PlateBody, ink.PlateBody);
    }

    [Fact]
    public void Reflex_IsDirected()
    {
        foreach (var palette in DesktopPalette.Presets)
        {
            var s = Surface(palette);
            Assert.True(s.ReflexLit.A > s.ReflexBody.A && s.ReflexBody.A > s.ReflexFade.A,
                $"{palette.Name}: the reflex is brightest where the light strikes and falls off along the rim");
            Assert.True(s.CaptionEdgeLit.A > s.CaptionEdge.A);
        }
    }

    [Theory]
    [InlineData(0xFF, 0xFF, 0xFF)] // A white document behind the switcher.
    [InlineData(0xE8, 0xC4, 0x3A)] // A bright, saturated photo.
    [InlineData(0x80, 0x80, 0x80)] // A busy mid-gray UI.
    public void Caption_StaysReadableOverBrightAndBusyBackgrounds(byte r, byte g, byte b)
    {
        var behind = new GlassColor(0xFF, r, g, b);
        foreach (var palette in DesktopPalette.Presets)
        {
            var s = Surface(palette);
            var pill = s.CaptionFill.Over(behind);
            Assert.True(GlassColor.Contrast(s.Text, pill) >= 7, $"{palette.Name}: title contrast over {behind}");
            Assert.True(GlassColor.Contrast(s.TextSecondary, pill) >= 4.5, $"{palette.Name}: app name contrast over {behind}");
        }
    }

    [Fact]
    public void TransparencyOff_MakesEverySurfaceSolid()
    {
        foreach (var palette in DesktopPalette.Presets)
        {
            var s = Surface(palette, glass: false);
            Assert.True(s.Opaque);
            Assert.All(Fills(s), fill => Assert.Equal(0xFF, fill.A));
            Assert.False(Surface(palette).Opaque);
        }
    }

    [Fact]
    public void Performance_HasNoGlowOrShadow()
    {
        var performance = GraphicsProfile.For(GraphicsQuality.Performance, animationsEnabled: true, transparencyEnabled: true);
        var s = InkGlass.Switcher(DesktopPalette.Ink, Accent, performance.Glass, performance.RingGlow,
            performance.Shadows != ShadowMode.Off);
        Assert.Equal(0, s.HaloStep);
        Assert.False(s.CastsShadow);
        Assert.True(s.Opaque);
    }

    [Fact]
    public void ContrastTheme_UsesOpaqueSystemColorsOnly()
    {
        var contrast = new ContrastColors(
            Window: new(0xFF, 0, 0, 0), WindowText: new(0xFF, 0xFF, 0xFF, 0xFF), Highlight: new(0xFF, 0x1A, 0xEB, 0xFF),
            HighlightText: new(0xFF, 0, 0, 0), GrayText: new(0xFF, 0x3F, 0xF2, 0x3F));
        GlassColor[] system = [contrast.Window, contrast.WindowText, contrast.Highlight, contrast.GrayText];
        foreach (var palette in DesktopPalette.Presets)
        {
            var s = InkGlass.Switcher(palette, Accent, glass: true, glow: true, shadows: true, contrast);
            Assert.True(s.Opaque);
            Assert.False(s.CastsShadow);
            Assert.Equal(0, s.HaloStep);
            foreach (var (name, color) in Idle(s).Append((nameof(s.Detent), s.Detent)).Append((nameof(s.ChipEdgeFocused), s.ChipEdgeFocused)))
            {
                Assert.Equal(0xFF, color.A);
                Assert.Contains(color, system);
            }
            Assert.Equal(contrast.Highlight, s.ChipEdgeFocused);
        }
    }

    [Fact]
    public void GlassColor_ParsesThemeTokens()
    {
        Assert.Equal(new GlassColor(0xF5, 0x16, 0x16, 0x16), GlassColor.From(DesktopPalette.Ink.GlassElevated));
        Assert.Equal(new GlassColor(0xFF, 0xED, 0xE6, 0xD8), GlassColor.From(DesktopPalette.Ink.TextPrimary));
        Assert.Equal(new GlassColor(0x10, 0xED, 0xE6, 0xD8), GlassColor.From(DesktopPalette.Ink.TextPrimary, 0x10));
        Assert.Equal(21, GlassColor.Contrast(new(0xFF, 0, 0, 0), new(0xFF, 0xFF, 0xFF, 0xFF)), precision: 3);
    }
}
