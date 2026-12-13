namespace Helios.Library.Tests;

public sealed class DesktopFeelTests
{
    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ViewEntrance_RespectsStyleAndMirrorsBackNavigation(bool details)
    {
        foreach (bool forward in new[] { true, false })
        {
            int sign = forward ? 1 : -1;
            var fade = DesktopFeel.ViewEntrance(TransitionStyle.Fade, forward, details);
            Assert.Equal((0f, 0f, 1f, 150), fade);
            var slide = DesktopFeel.ViewEntrance(TransitionStyle.Slide, forward, details);
            Assert.Equal(details ? 0f : sign * 12f, slide.X);
            Assert.Equal(details ? sign * 10f : 0f, slide.Y);
            Assert.Equal(1f, slide.Scale);
            var zoom = DesktopFeel.ViewEntrance(TransitionStyle.Zoom, forward, details);
            Assert.InRange((1f - zoom.Scale) * sign, .005f, .013f);
            Assert.Equal(sign * 5f, zoom.Y);
            Assert.InRange(zoom.DurationMs, 120, 220);
        }
    }

    [Theory]
    [InlineData(GraphicsQuality.Performance)]
    [InlineData(GraphicsQuality.Balanced)]
    [InlineData(GraphicsQuality.Ultra)]
    public void WorkDesktopProfile_IsStillAndSparse(GraphicsQuality quality)
    {
        var console = GraphicsProfile.For(quality, animationsEnabled: true, transparencyEnabled: true);
        var desktop = console.ForWorkDesktop();
        Assert.False(desktop.LivingBackground);
        Assert.False(desktop.AmbientMotion);
        Assert.False(desktop.LightSweep);
        Assert.False(desktop.PointerLight);
        Assert.False(desktop.Parallax);
        Assert.Equal(0, desktop.LightRays);
        Assert.Equal(1, desktop.Saturation);
        Assert.InRange(desktop.Particles, 0, GraphicsProfile.WorkDesktopParticles);
        Assert.InRange(desktop.AuroraPools, 0, 3);
        // Static effects stay: they cost nothing per frame.
        Assert.Equal(console.Blur, desktop.Blur);
        Assert.Equal(console.Glass, desktop.Glass);
        Assert.Equal(console.Shadows, desktop.Shadows);
        Assert.Equal(console.Motion, desktop.Motion);
    }

    [Fact]
    public void ParticleCounts_StayRestrained()
    {
        Assert.InRange(GraphicsProfile.BalancedParticles, 1, 12);
        Assert.InRange(GraphicsProfile.UltraParticles, GraphicsProfile.BalancedParticles, 20);
        Assert.Equal(0, GraphicsProfile.For(GraphicsQuality.Ultra, animationsEnabled: false, transparencyEnabled: true).Particles);
    }

    [Fact]
    public void MenuSounds_AreOffOnTheWorkDesktopUnlessAControllerDrives()
    {
        Assert.False(DesktopFeel.MenuSounds(workDesktop: true, controllerInput: false));
        Assert.True(DesktopFeel.MenuSounds(workDesktop: true, controllerInput: true));
        Assert.True(DesktopFeel.MenuSounds(workDesktop: true, controllerInput: false, desktopSounds: true));
        Assert.True(DesktopFeel.MenuSounds(workDesktop: false, controllerInput: false));
    }

    [Theory]
    [InlineData(60, 1, true, 120)]
    [InlineData(180, 1, true, 180)]
    [InlineData(620, 1, true, 220)]
    [InlineData(300, .5, true, 150)]
    [InlineData(620, 1, false, 620)]
    [InlineData(300, 2, false, 600)]
    [InlineData(300, 0, true, 1)]
    public void Transitions_StayShortOnTheWorkDesktop(double ms, double scale, bool workDesktop, double expected) =>
        Assert.Equal(expected, DesktopFeel.TransitionMs(ms, scale, workDesktop));

    private static readonly (int, int, int, int) Monitor = (0, 0, 2560, 1440);
    private static readonly (int, int, int, int) Work = (0, 0, 2560, 1392);

    [Fact]
    public void Occluded_WhenAMaximizedOrFullScreenWindowCoversTheMonitor()
    {
        Assert.True(DesktopFeel.Occluded(Monitor, false, Monitor, Work, desktopMinimized: false));
        Assert.True(DesktopFeel.Occluded((-8, -8, 2568, 1400), true, Monitor, Work, desktopMinimized: false));
        Assert.True(DesktopFeel.Occluded(null, false, Monitor, Work, desktopMinimized: true));
    }

    [Fact]
    public void SpanningWindowCanCoverMonitorWithItsCenterElsewhere()
    {
        Assert.True(DesktopFeel.Occluded((0, 0, 6000, 1440), false, Monitor, Work, desktopMinimized: false));
        Assert.True(DesktopFeel.Occluded((0, 0, 6000, 1392), true, Monitor, Work, desktopMinimized: false));
    }

    [Fact]
    public void NotOccluded_ByOrdinaryWindowsOrOtherMonitors()
    {
        Assert.False(DesktopFeel.Occluded((200, 200, 1400, 1000), false, Monitor, Work, desktopMinimized: false));
        Assert.False(DesktopFeel.Occluded((-8, -8, 2568, 1400), false, Monitor, Work, desktopMinimized: false));
        Assert.False(DesktopFeel.Occluded((2560, 0, 5120, 1440), true, Monitor, Work, desktopMinimized: false));
        Assert.False(DesktopFeel.Occluded(null, false, Monitor, Work, desktopMinimized: false));
    }
}
