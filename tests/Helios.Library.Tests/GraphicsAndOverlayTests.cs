using Helios.Library;

namespace Helios.Library.Tests;

public sealed class GraphicsProfileTests
{
    [Fact]
    public void BalancedIsTheDefaultAndUnknownValuesFallBack()
    {
        Assert.Equal(GraphicsQuality.Balanced, GraphicsProfile.Parse(null));
        Assert.Equal(GraphicsQuality.Balanced, GraphicsProfile.Parse("Cinematic"));
        Assert.Equal(GraphicsQuality.Balanced, GraphicsProfile.Parse("7"));
        Assert.Equal(GraphicsQuality.Ultra, GraphicsProfile.Parse("ultra"));
        Assert.Equal(GraphicsQuality.Performance, GraphicsProfile.Parse(nameof(GraphicsQuality.Performance)));
    }

    [Fact]
    public void PerformanceDropsEveryCostlyEffect()
    {
        var profile = GraphicsProfile.For(GraphicsQuality.Performance, animationsEnabled: true, transparencyEnabled: true);
        Assert.True(profile.Motion);
        Assert.False(profile.Blur);
        Assert.False(profile.PointerLight);
        Assert.False(profile.Parallax);
        Assert.False(profile.AmbientMotion);
        Assert.Equal(ShadowMode.Off, profile.Shadows);
        Assert.Equal(0, profile.LightRays);
        Assert.True(profile.AuroraPools > 0); // The aurora still colors the screen, standing still.
    }

    [Fact]
    public void HigherQualityDrawsARicherAurora()
    {
        var balanced = GraphicsProfile.For(GraphicsQuality.Balanced, true, true);
        var ultra = GraphicsProfile.For(GraphicsQuality.Ultra, true, true);
        Assert.True(balanced.AmbientMotion);
        Assert.True(balanced.LightRays > 0);
        Assert.True(ultra.AuroraPools > balanced.AuroraPools);
        Assert.True(ultra.LightRays > balanced.LightRays);

        var still = GraphicsProfile.For(GraphicsQuality.Ultra, animationsEnabled: false, true);
        Assert.Equal(0, still.LightRays);
        Assert.True(still.AuroraPools > 0);
    }

    [Fact]
    public void LivingBackgroundOffStillsTheAuroraAndRays()
    {
        var calm = GraphicsProfile.For(GraphicsQuality.Ultra, true, true).With(UiPreferences.Default with { LivingBackground = false });
        Assert.False(calm.AmbientMotion);
        Assert.Equal(0, calm.LightRays);
        Assert.False(calm.LivingBackground);
        Assert.True(calm.AuroraPools > 0);
        Assert.True(calm.Particles > 0); // Particles have their own switch.
    }

    [Fact]
    public void WindowsAccessibilitySettingsWinOverUltra()
    {
        var still = GraphicsProfile.For(GraphicsQuality.Ultra, animationsEnabled: false, transparencyEnabled: true);
        Assert.False(still.Motion);
        Assert.False(still.Parallax);
        Assert.False(still.PointerLight);
        Assert.False(still.AmbientMotion);
        Assert.True(still.Blur);

        var opaque = GraphicsProfile.For(GraphicsQuality.Ultra, animationsEnabled: true, transparencyEnabled: false);
        Assert.False(opaque.Blur);
        Assert.False(opaque.Glass);
        Assert.True(opaque.Parallax);
    }

    [Fact]
    public void CinemaKeepsArtSharpAndGridsGetTheCalmestBackground()
    {
        var profile = GraphicsProfile.For(GraphicsQuality.Balanced, true, true);
        Assert.Equal(0, profile.BlurFor(HomeLayout.Cinema, details: false));
        Assert.True(profile.BlurFor(HomeLayout.Grid, false) > profile.BlurFor(HomeLayout.Shelves, false));
        Assert.True(profile.BlurFor(HomeLayout.Shelves, details: true) < profile.BlurFor(HomeLayout.Shelves, false));
        Assert.Equal(0, GraphicsProfile.For(GraphicsQuality.Performance, true, true).BlurFor(HomeLayout.Grid, false));
    }
}

public sealed class ArtworkPaletteTests
{
    private static byte[] Fill(int width, int height, Func<int, int, (byte R, byte G, byte B, byte A)> pixel)
    {
        var data = new byte[width * height * 4];
        for (int y = 0; y < height; y++)
        for (int x = 0; x < width; x++)
        {
            var (r, g, b, a) = pixel(x, y);
            int index = (y * width + x) * 4;
            data[index] = b;
            data[index + 1] = g;
            data[index + 2] = r;
            data[index + 3] = a;
        }
        return data;
    }

    [Fact]
    public void FindsTheSceneColorAndIgnoresLetterboxing()
    {
        // A teal scene with black bars top and bottom.
        var art = Fill(32, 32, (_, y) => y < 6 || y > 25 ? ((byte)0, (byte)0, (byte)0, (byte)255) : ((byte)20, (byte)150, (byte)160, (byte)255));
        var color = ArtworkPalette.Dominant(art, 32, 32);
        Assert.NotNull(color);
        Assert.Equal(((byte)20, (byte)150, (byte)160), color.Value);
    }

    [Fact]
    public void SaturatedAreasOutweighLargeGrayOnes()
    {
        // Two thirds gray stone, one third red banner.
        var art = Fill(30, 30, (x, _) => x < 20 ? ((byte)120, (byte)120, (byte)124, (byte)255) : ((byte)200, (byte)30, (byte)40, (byte)255));
        var color = ArtworkPalette.Dominant(art, 30, 30);
        Assert.NotNull(color);
        Assert.True(color.Value.R > 150 && color.Value.G < 80);
    }

    [Fact]
    public void GrayOrTransparentArtHasNoDominantColor()
    {
        Assert.Null(ArtworkPalette.Dominant(Fill(16, 16, (_, _) => ((byte)128, (byte)128, (byte)128, (byte)255)), 16, 16));
        Assert.Null(ArtworkPalette.Dominant(Fill(16, 16, (_, _) => ((byte)255, (byte)0, (byte)0, (byte)0)), 16, 16));
        Assert.Null(ArtworkPalette.Dominant([], 16, 16));
    }

    [Fact]
    public void GlowStaysVisibleOnTheDarkBase()
    {
        var muddy = ArtworkPalette.Glow((30, 18, 10));
        var neon = ArtworkPalette.Glow((0, 255, 0));
        foreach (var (r, g, b) in new[] { muddy, neon })
        {
            int max = Math.Max(r, Math.Max(g, b)), min = Math.Min(r, Math.Min(g, b));
            double lightness = (max + min) / 510.0;
            Assert.InRange(lightness, .41, .61);
        }
        Assert.True(muddy.R > muddy.B); // Keeps the hue.
    }

    [Fact]
    public void PaletteFindsDistinctHuesMostProminentFirst()
    {
        // Half deep blue sky, a third orange sunset, the rest a slightly different blue that must not count twice.
        var art = Fill(30, 30, (x, _) => x < 15 ? ((byte)30, (byte)60, (byte)200, (byte)255)
            : x < 25 ? ((byte)230, (byte)120, (byte)30, (byte)255)
            : ((byte)40, (byte)70, (byte)210, (byte)255));
        var palette = ArtworkPalette.Palette(art, 30, 30);
        Assert.Equal(2, palette.Count);
        Assert.True(palette[0].B > 150 && palette[0].R < 80); // Blue first.
        Assert.True(palette[1].R > 200 && palette[1].B < 80); // Then orange.
        Assert.Equal(palette[0], ArtworkPalette.Dominant(art, 30, 30));
    }

    [Fact]
    public void PaletteIgnoresAHandfulOfStrayPixels()
    {
        // Green art with a few red pixels: far below an eighth of the green, so the red never colors the light.
        var art = Fill(32, 32, (x, y) => x == 0 && y < 4 ? ((byte)220, (byte)20, (byte)20, (byte)255) : ((byte)40, (byte)170, (byte)60, (byte)255));
        Assert.Single(ArtworkPalette.Palette(art, 32, 32));
        Assert.Empty(ArtworkPalette.Palette(Fill(16, 16, (_, _) => ((byte)128, (byte)128, (byte)128, (byte)255)), 16, 16));
    }

    [Fact]
    public void AuroraSpreadsOneColorIntoRelatedHues()
    {
        var aurora = ArtworkPalette.Aurora([(200, 40, 40)], 6);
        Assert.Equal(6, aurora.Count);
        Assert.True(aurora.Take(3).Distinct().Count() == 3); // The red plus a neighbor on each side.
        Assert.Equal(ArtworkPalette.AuroraTone((200, 40, 40)), aurora[0]);
        Assert.NotEqual(aurora[0], aurora[3]); // The second round drifts, so no two pools match exactly.
        Assert.Empty(ArtworkPalette.Aurora([], 6));
    }

    [Fact]
    public void AuroraTonesAreDeepAndSaturated()
    {
        foreach (var color in new (byte, byte, byte)[] { (240, 220, 180), (40, 30, 20), (120, 200, 120) })
        {
            var (r, g, b) = ArtworkPalette.AuroraTone(color);
            int max = Math.Max(r, Math.Max(g, b)), min = Math.Min(r, Math.Min(g, b));
            Assert.InRange((max + min) / 510.0, .29, .47); // Never pastel, never mud.
            Assert.True(max - min > 90); // Clearly colored.
        }
    }

    [Fact]
    public void AuroraKeepsAGrayAccentGray()
    {
        foreach (var (r, g, b) in ArtworkPalette.Aurora([(150, 150, 156)], 4))
            Assert.True(Math.Max(r, Math.Max(g, b)) - Math.Min(r, Math.Min(g, b)) < 20);
    }
}

public sealed class OverlayPolicyTests
{
    [Fact]
    public void SteamGamesAndTheSteamClientKeepTheSteamOverlay()
    {
        Assert.Equal(OverlayRoute.Steam, OverlayPolicy.Route(new(false, @"D:\SteamLibrary\steamapps\common\Hades\Hades.exe", true)));
        Assert.Equal(OverlayRoute.Steam, OverlayPolicy.Route(new(false, @"C:\Program Files (x86)\Steam\steam.exe", true)));
        Assert.Equal(OverlayRoute.Steam, OverlayPolicy.Route(new(false, @"C:\Games\Other\game.exe", true, IsSessionProcess: true, SessionSource: GameSource.Steam)));
    }

    [Fact]
    public void OtherFullScreenGamesGetTheHeliosOverlay()
    {
        Assert.Equal(OverlayRoute.Game, OverlayPolicy.Route(new(false, @"C:\XboxGames\Forza\Content\forza.exe", true)));
        Assert.Equal(OverlayRoute.Game, OverlayPolicy.Route(new(false, @"C:\Games\Indie\indie.exe", false, IsSessionProcess: true, SessionSource: GameSource.Manual)));
    }

    [Fact]
    public void DesktopAppsAndTheShellAreLeftAlone()
    {
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(new(false, @"C:\Windows\explorer.exe", true)));
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(new(false, @"C:\Program Files\Editor\editor.exe", false)));
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(new(false, null, false)));
        Assert.Equal(OverlayRoute.Helios, OverlayPolicy.Route(new(true, @"C:\Program Files\WindowsApps\Helios\Helios.Launcher.exe", true)));
    }

    [Fact]
    public void SessionMatchingSkipsLaunchersAndTheShell()
    {
        var soon = TimeSpan.FromSeconds(8);
        Assert.False(OverlayPolicy.CanBeSession(GameSource.Steam, @"C:\Program Files (x86)\Steam\steam.exe", false, soon));
        Assert.False(OverlayPolicy.CanBeSession(GameSource.Steam, @"C:\Launchers\Other\launcher.exe", false, soon));
        Assert.True(OverlayPolicy.CanBeSession(GameSource.Steam, @"E:\steamapps\common\Portal 2\portal2.exe", false, soon));
        Assert.True(OverlayPolicy.CanBeSession(GameSource.Manual, @"C:\Games\game.exe", false, soon));
        Assert.False(OverlayPolicy.CanBeSession(GameSource.Manual, @"C:\Windows\explorer.exe", false, soon));
        Assert.False(OverlayPolicy.CanBeSession(GameSource.Manual, @"C:\Games\game.exe", true, soon));
        Assert.False(OverlayPolicy.CanBeSession(GameSource.Manual, @"C:\Games\game.exe", false, TimeSpan.FromMinutes(5)));
    }

    [Theory]
    [InlineData(20, "Just started")]
    [InlineData(60 * 12, "Playing for 12 min")]
    [InlineData(60 * 60, "Playing for 1 h")]
    [InlineData(60 * 95, "Playing for 1 h 35 min")]
    public void PlayTimeReadsNaturally(int seconds, string expected) =>
        Assert.Equal(expected, OverlayPolicy.PlayTime(TimeSpan.FromSeconds(seconds)));
}

public sealed class HdrSettingsTests
{
    [Theory]
    [InlineData(null, false)]
    [InlineData("", false)]
    [InlineData("SwapEffectUpgradeEnable=1;", false)]
    [InlineData("SwapEffectUpgradeEnable=1;AutoHDREnable=1;", true)]
    [InlineData("AutoHDREnable=2097;VRROptimizeEnable=0;", true)]
    [InlineData("AutoHDREnable=2096;", false)]
    [InlineData(" autohdrenable = 1 ", true)]
    [InlineData("AutoHDREnable=on;", false)]
    public void ReadsTheAutoHdrSwitch(string? settings, bool expected) =>
        Assert.Equal(expected, HdrSettings.AutoHdrEnabled(settings));

    [Fact]
    public void DescribesWhatTheDisplayAndWindowsAllow()
    {
        Assert.Contains("does not support HDR", HdrSettings.Describe(false, false, true, 0, true));
        Assert.Contains("240 nits", HdrSettings.Describe(true, true, false, 240, false));
        Assert.Contains("Turn it on", HdrSettings.Describe(true, true, false, 240, false));
        Assert.Contains("while a game runs", HdrSettings.Describe(true, false, true, 0, switchForGames: true));
        Assert.Contains("once HDR is on", HdrSettings.Describe(true, false, true, 0, switchForGames: false));
    }

    [Fact]
    public void BlackLevelCorrectionFollowsGamma22WithinALevel()
    {
        for (int level = 0; level <= 255; level++)
        {
            double value = level / 255.0;
            Assert.InRange(HdrSettings.CorrectBlackLevel(value) * 255, HdrSettings.Gamma22AsSrgb(value) * 255 - 1, HdrSettings.Gamma22AsSrgb(value) * 255 + 1);
        }
        Assert.Equal(0, Math.Round(HdrSettings.CorrectBlackLevel(0) * 255));
        Assert.Equal(255, Math.Round(HdrSettings.CorrectBlackLevel(1) * 255));
        // Helios's base color (13 of 255) goes to about 5, which Windows then shows as dark as a gamma 2.2 display would.
        Assert.InRange(HdrSettings.CorrectBlackLevel(13 / 255.0) * 255, 4, 6);
    }

    [Fact]
    public void BlackLevelCorrectionIsOnUntilTurnedOff()
    {
        Assert.True(UiPreferences.Default.HdrBlackLevel);
        Assert.False(UiPreferences.FromJson((UiPreferences.Default with { HdrBlackLevel = false }).ToJson()).HdrBlackLevel);
    }

    [Fact]
    public void SwitchingToHdrForGamesIsOffUntilChosenAndSurvivesSaving()
    {
        Assert.False(UiPreferences.Default.HdrForGames);
        var chosen = UiPreferences.Default with { HdrForGames = true };
        Assert.True(UiPreferences.FromJson(chosen.ToJson()).HdrForGames);
        Assert.False(UiPreferences.FromJson("{\"sounds\":false}").HdrForGames);
    }
}
