namespace Helios.Library;

/// <summary>The graphics quality presets in Settings. Like a game's quality setting, higher presets cost more GPU time.</summary>
public enum GraphicsQuality
{
    Performance,
    Balanced,
    Ultra,
}

public enum ShadowMode
{
    /// <summary>No tile shadows.</summary>
    Off,
    /// <summary>Only the hovered or focused tile casts a shadow.</summary>
    Selective,
    /// <summary>Every tile rests on a soft shadow that deepens on hover and focus.</summary>
    Full,
}

/// <summary>
/// The effects Helios renders at one quality level, after the Windows accessibility settings are applied.
/// Turning off Animation effects removes all motion, and turning off Transparency effects removes blur and glass.
/// Nothing here renders continuously while a game has the foreground.
/// </summary>
public sealed record GraphicsProfile(
    GraphicsQuality Quality,
    bool Motion,
    bool Blur,
    float BlurAmount,
    float Saturation,
    bool Vignette,
    bool PointerLight,
    bool Parallax,
    ShadowMode Shadows,
    bool AmbientMotion,
    bool Glass,
    bool LivePreview,
    bool RingGlow,
    int Particles = 0,
    bool LivingBackground = false,
    bool LightSweep = false,
    int AuroraPools = 0,
    int LightRays = 0)
{
    public const string SettingKey = "graphics";

    public static IReadOnlyList<GraphicsQuality> Levels { get; } = [GraphicsQuality.Performance, GraphicsQuality.Balanced, GraphicsQuality.Ultra];

    public static GraphicsProfile For(GraphicsQuality quality, bool animationsEnabled, bool transparencyEnabled) => quality switch
    {
        GraphicsQuality.Performance => new(quality, animationsEnabled, Blur: false, BlurAmount: 0, Saturation: 1, Vignette: false,
            PointerLight: false, Parallax: false, ShadowMode.Off, AmbientMotion: false, Glass: false,
            LivePreview: false, RingGlow: false, Particles: 0, LivingBackground: false, LightSweep: false,
            AuroraPools: 3, LightRays: 0),
        GraphicsQuality.Ultra => new(quality, animationsEnabled, Blur: transparencyEnabled, BlurAmount: 26, Saturation: 1.22f, Vignette: true,
            PointerLight: animationsEnabled, Parallax: animationsEnabled, ShadowMode.Full, AmbientMotion: animationsEnabled, Glass: transparencyEnabled,
            LivePreview: true, RingGlow: animationsEnabled,
            Particles: animationsEnabled ? UltraParticles : 0, LivingBackground: animationsEnabled, LightSweep: animationsEnabled,
            AuroraPools: 6, LightRays: animationsEnabled ? 5 : 0),
        _ => new(GraphicsQuality.Balanced, animationsEnabled, Blur: transparencyEnabled, BlurAmount: 16, Saturation: 1.1f, Vignette: true,
            PointerLight: animationsEnabled, Parallax: false, ShadowMode.Selective, AmbientMotion: animationsEnabled, Glass: transparencyEnabled,
            LivePreview: true, RingGlow: animationsEnabled,
            Particles: animationsEnabled ? BalancedParticles : 0, LivingBackground: animationsEnabled, LightSweep: animationsEnabled,
            AuroraPools: 4, LightRays: animationsEnabled ? 3 : 0),
    };

    /// <summary>Particle counts, dialed back so the field reads as distant dust rather than snow.</summary>
    public const int BalancedParticles = 10;
    public const int UltraParticles = 18;

    /// <summary>The most particles the Work desktop ever shows, at any quality.</summary>
    public const int WorkDesktopParticles = 6;

    /// <summary>
    /// The calm profile for the Work desktop, where people code and read: the background stands still (no drifting
    /// aurora, light rays, sweeps, zoom or pan), color grading is neutral, tiles do not tilt or follow the pointer,
    /// and only a few slow particles remain. Blur, glass, shadows and live previews are kept: they are static.
    /// </summary>
    public GraphicsProfile ForWorkDesktop() => this with
    {
        Saturation = 1,
        PointerLight = false,
        Parallax = false,
        AmbientMotion = false,
        LivingBackground = false,
        LightSweep = false,
        LightRays = 0,
        AuroraPools = Math.Min(AuroraPools, 3),
        Particles = Math.Min(Particles, WorkDesktopParticles),
    };

    /// <summary>
    /// Turns off the effects the person switched off in Settings. Preferences can only remove effects: they never
    /// bring back something the quality level or the Windows accessibility settings ruled out. Living background
    /// covers everything in the background that moves on its own except the particles: the zoom and pan of the art,
    /// the drifting aurora and the light rays. With it off, the aurora still colors the screen, standing still.
    /// </summary>
    public GraphicsProfile With(UiPreferences preferences) => this with
    {
        Particles = preferences.Particles ? Particles : 0,
        LivingBackground = LivingBackground && preferences.LivingBackground,
        AmbientMotion = AmbientMotion && preferences.LivingBackground,
        LightRays = preferences.LivingBackground ? LightRays : 0,
        LightSweep = LightSweep && preferences.LightSweep,
    };

    /// <summary>Balanced unless the saved value names another level. Unknown values from newer versions fall back too.</summary>
    public static GraphicsQuality Parse(string? value) =>
        Enum.TryParse(value, ignoreCase: true, out GraphicsQuality quality) && Enum.IsDefined(quality) ? quality : GraphicsQuality.Balanced;

    public static string Label(GraphicsQuality quality) => quality switch
    {
        GraphicsQuality.Performance => "Performance",
        GraphicsQuality.Ultra => "Ultra",
        _ => "Balanced",
    };

    public static string Describe(GraphicsQuality quality) => quality switch
    {
        GraphicsQuality.Performance => "Smooth motion and still ambient color, without blur, shadows, particles, light rays, pointer lighting or live window previews in the app switcher. Best for handhelds on battery.",
        GraphicsQuality.Ultra => "Strong blur and color grading, a six-color aurora and five light rays drifting behind everything, shadows on every tile, pointer lighting, parallax, a dense particle field and a glowing app switcher with live previews.",
        _ => "Blurred, color-graded backgrounds that slowly drift, a flowing aurora of the game's colors with soft light rays, floating light particles, pointer lighting, shadows on the tile you point at or select, and live window previews in the app switcher.",
    };

    /// <summary>
    /// How much of the profile's blur a screen gets. Cinema shows the art at full strength, and grids of text need
    /// the calmest background.
    /// </summary>
    public float BlurFor(HomeLayout layout, bool details) =>
        !Blur ? 0 : details ? BlurAmount * .35f : layout switch
        {
            HomeLayout.Cinema => 0,
            HomeLayout.Spotlight => BlurAmount * .5f,
            HomeLayout.Grid => BlurAmount * 1.3f,
            _ => BlurAmount,
        };
}
