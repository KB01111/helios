using Helios.Library;

namespace Helios.Library.Tests;

public sealed class UiPreferencesTests
{
    [Fact]
    public void RoundTripsThroughJson()
    {
        var preferences = new UiPreferences(AnimationSpeed.Snappy, TransitionStyle.Slide, FocusStyle.Border, FocusZoom.Large,
            TileLabels.Focused, Particles: false, LivingBackground: false, LightSweep: false, AnchoredShelves: false,
            HoverFeature: false, Sounds: true, SoundVolume: 35, BackgroundBrightness: 120, ShowBattery: false, Clock24Hour: true);
        Assert.Equal(preferences, UiPreferences.FromJson(preferences.ToJson()));
    }

    [Theory]
    [InlineData(null)]
    [InlineData("")]
    [InlineData("not json")]
    [InlineData("""{"speed":"warp"}""")]
    [InlineData("""{"speed":7}""")]
    public void MalformedValuesGiveTheDefaults(string? json) =>
        Assert.Equal(UiPreferences.Default, UiPreferences.FromJson(json));

    [Fact]
    public void MissingFieldsFromOlderVersionsKeepTheirDefaults()
    {
        var preferences = UiPreferences.FromJson("""{"sounds":true}""");
        Assert.True(preferences.Sounds);
        Assert.Equal(UiPreferences.Default with { Sounds = true }, preferences);
    }

    [Fact]
    public void TheHeliosDesktopIsUsedInAWindowByDefault()
    {
        Assert.True(UiPreferences.Default.ShellInWindow);
        // Saved before the switch existed: the window picks up the Helios desktop too.
        Assert.True(UiPreferences.FromJson("""{"sounds":true}""").ShellInWindow);
        Assert.False(UiPreferences.FromJson("""{"shellInWindow":false}""").ShellInWindow);
    }

    [Theory]
    [InlineData(true, false, false, true)] // Xbox mode is always the shell.
    [InlineData(false, true, false, true)] // So is full screen on the Windows desktop.
    [InlineData(false, false, true, true)] // A window wears the Helios desktop while the switch is on.
    [InlineData(false, false, false, false)] // With it off, a window keeps the classic Home.
    public void PresentsAsTheShellOutsideXboxMode(bool xboxMode, bool fullScreen, bool shellInWindow, bool expected) =>
        Assert.Equal(expected, UiPreferences.PresentsAsShell(xboxMode, fullScreen, shellInWindow));

    [Fact]
    public void NumbersAreClamped()
    {
        var preferences = UiPreferences.FromJson("""{"soundVolume":400,"backgroundBrightness":5}""");
        Assert.Equal(100, preferences.SoundVolume);
        Assert.Equal(UiPreferences.MinBrightness, preferences.BackgroundBrightness);
        Assert.Equal(UiPreferences.MaxBrightness, (UiPreferences.Default with { BackgroundBrightness = 999 }).Normalize().BackgroundBrightness);
    }

    [Fact]
    public void SpeedAndZoomScaleInTheRightDirection()
    {
        Assert.True(new UiPreferences(Speed: AnimationSpeed.Relaxed).DurationScale > 1);
        Assert.Equal(1, UiPreferences.Default.DurationScale);
        Assert.True(new UiPreferences(Speed: AnimationSpeed.Snappy).DurationScale < 1);
        Assert.True(new UiPreferences(Zoom: FocusZoom.Subtle).FocusScale < UiPreferences.Default.FocusScale);
        Assert.True(new UiPreferences(Zoom: FocusZoom.Large).FocusScale > UiPreferences.Default.FocusScale);
    }

    [Fact]
    public void PreferencesOnlyEverRemoveEffects()
    {
        var everything = UiPreferences.Default;
        var nothing = everything with { Particles = false, LivingBackground = false, LightSweep = false };

        var ultra = GraphicsProfile.For(GraphicsQuality.Ultra, true, true);
        Assert.Equal(ultra, ultra.With(everything));
        var trimmed = ultra.With(nothing);
        Assert.Equal(0, trimmed.Particles);
        Assert.False(trimmed.LivingBackground);
        Assert.False(trimmed.LightSweep);

        // Performance and reduced motion rule effects out, whatever the preferences say.
        var performance = GraphicsProfile.For(GraphicsQuality.Performance, true, true).With(everything);
        Assert.Equal(0, performance.Particles);
        Assert.False(performance.LivingBackground);
        var still = GraphicsProfile.For(GraphicsQuality.Ultra, animationsEnabled: false, true).With(everything);
        Assert.Equal(0, still.Particles);
        Assert.False(still.LivingBackground);
        Assert.False(still.LightSweep);
    }

    [Fact]
    public void UltraHasTheDensestParticleField()
    {
        var balanced = GraphicsProfile.For(GraphicsQuality.Balanced, true, true);
        var ultra = GraphicsProfile.For(GraphicsQuality.Ultra, true, true);
        Assert.True(balanced.Particles > 0);
        Assert.True(ultra.Particles > balanced.Particles);
    }

    [Fact]
    public void MotionCurveRoundTripsAndUnknownCurvesFallBack()
    {
        var preferences = UiPreferences.Default with { Curve = MotionCurve.Bouncy, Parallax = false, LayoutMotion = false };
        Assert.Contains("\"curve\":\"bouncy\"", preferences.ToJson());
        Assert.Equal(preferences, UiPreferences.FromJson(preferences.ToJson()));
        Assert.Equal(MotionCurve.Fluent, (UiPreferences.Default with { Curve = (MotionCurve)42 }).Normalize().Curve);
        Assert.Equal(UiPreferences.Default, UiPreferences.FromJson("""{"curve":"wobbly"}"""));
        Assert.All(Enum.GetValues<MotionCurve>(), curve => Assert.False(string.IsNullOrWhiteSpace(UiPreferences.Label(curve))));
    }
}
