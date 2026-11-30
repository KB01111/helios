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
