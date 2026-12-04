using System.Text.Json;

namespace Helios.Library;

/// <summary>How fast every Helios animation plays.</summary>
public enum AnimationSpeed { Relaxed, Standard, Snappy }

/// <summary>What Home leads with.</summary>
public enum HomeFocus
{
    /// <summary>
    /// A desktop: the selected workspace's icons, widgets and a dock. The default: Helios is a workspace first.
    /// </summary>
    Work,
    /// <summary>The original console home: the featured game's hero and game shelves first.</summary>
    Play,
}

/// <summary>How a screen arrives when you change tabs or open a game.</summary>
public enum TransitionStyle
{
    /// <summary>Screens slide in the direction you moved.</summary>
    Slide,
    /// <summary>Screens rise out of the background with a slight zoom, like a console home.</summary>
    Zoom,
    /// <summary>A plain crossfade.</summary>
    Fade,
}

/// <summary>
/// The easing curve every arrival uses (the WinUI Gallery's EasingFunction set, folded into named personalities).
/// Exits always ease in plainly: only things arriving get character.
/// </summary>
public enum MotionCurve
{
    /// <summary>Fast start, long soft landing: Fluent's decelerate curve. The default.</summary>
    Fluent,
    /// <summary>A sine ease: calm and even, for people who find motion distracting.</summary>
    Gentle,
    /// <summary>A back ease: lands a little past the target and settles.</summary>
    Expressive,
    /// <summary>An elastic ease: one soft wobble on arrival.</summary>
    Springy,
    /// <summary>A bounce ease: drops in and bounces twice.</summary>
    Bouncy,
    /// <summary>An exponential ease: almost all of the travel happens at once.</summary>
    Crisp,
}

/// <summary>How the focused tile is marked.</summary>
public enum FocusStyle
{
    /// <summary>A soft, breathing ring of light around the tile.</summary>
    Glow,
    /// <summary>A solid accent border inside the tile.</summary>
    Border,
}

/// <summary>How much the focused tile grows.</summary>
public enum FocusZoom { Subtle, Standard, Large }

/// <summary>When game titles are drawn on tiles.</summary>
public enum TileLabels
{
    Always,
    /// <summary>Only the focused or hovered tile shows its title, so the shelf reads as pure art.</summary>
    Focused,
}

/// <summary>
/// Per-PC motion, sound and display preferences. Unlike a <see cref="ConsoleTheme"/>, these are not shared as files:
/// they describe this device and the person using it. Stored as JSON in the settings table.
/// </summary>
public sealed record UiPreferences(
    AnimationSpeed Speed = AnimationSpeed.Standard,
    TransitionStyle Transition = TransitionStyle.Zoom,
    FocusStyle Focus = FocusStyle.Glow,
    FocusZoom Zoom = FocusZoom.Standard,
    TileLabels Labels = TileLabels.Always,
    bool Particles = true,
    bool LivingBackground = true,
    bool LightSweep = true,
    bool AnchoredShelves = true,
    bool HoverFeature = true,
    bool Sounds = true,
    int SoundVolume = 60,
    int BackgroundBrightness = 100,
    bool ShowBattery = true,
    bool Clock24Hour = false,
    bool HdrForGames = false,
    bool HdrBlackLevel = true,
    HomeFocus Home = HomeFocus.Work,
    SwitcherStyle Switcher = SwitcherStyle.Ring,
    bool Tiling = true,
    bool TilingOnDesktop = false,
    TilingLayout Layout = TilingLayout.Dwindle,
    TilingGaps Gaps = TilingGaps.Small,
    bool FocusBorder = true,
    ClockFace Clock = ClockFace.Grand,
    bool WidgetMedia = true,
    bool WidgetSystem = true,
    bool WidgetCalendar = true,
    bool WidgetGames = true,
    bool MatchWallpaper = false,
    MotionCurve Curve = MotionCurve.Fluent,
    bool Parallax = true,
    bool LayoutMotion = true,
    BarStyle Bar = BarStyle.Islands,
    bool WidgetNight = true,
    bool ShellInWindow = true)
{
    public const string SettingKey = "preferences";
    public const int MinBrightness = 40;
    public const int MaxBrightness = 150;
    private const int MaxJsonLength = 8 * 1024;

    public static UiPreferences Default { get; } = new();

    public string ToJson() => JsonSerializer.Serialize(this, SettingsJson.Default.UiPreferences);

    /// <summary>Parses saved preferences. Missing fields keep their defaults; anything malformed gives the defaults.</summary>
    public static UiPreferences FromJson(string? json)
    {
        if (string.IsNullOrWhiteSpace(json) || json.Length > MaxJsonLength)
            return Default;
        try
        {
            return JsonSerializer.Deserialize(json, SettingsJson.Default.UiPreferences)?.Normalize() ?? Default;
        }
        catch (JsonException)
        {
            return Default;
        }
    }

    /// <summary>Clamps numbers and replaces unknown enum values so the UI can always render the result.</summary>
    public UiPreferences Normalize() => this with
    {
        Speed = Enum.IsDefined(Speed) ? Speed : Default.Speed,
        Transition = Enum.IsDefined(Transition) ? Transition : Default.Transition,
        Focus = Enum.IsDefined(Focus) ? Focus : Default.Focus,
        Zoom = Enum.IsDefined(Zoom) ? Zoom : Default.Zoom,
        Labels = Enum.IsDefined(Labels) ? Labels : Default.Labels,
        Home = Enum.IsDefined(Home) ? Home : Default.Home,
        Switcher = Enum.IsDefined(Switcher) ? Switcher : Default.Switcher,
        Layout = Enum.IsDefined(Layout) ? Layout : Default.Layout,
        Gaps = Enum.IsDefined(Gaps) ? Gaps : Default.Gaps,
        Clock = Enum.IsDefined(Clock) ? Clock : Default.Clock,
        Curve = Enum.IsDefined(Curve) ? Curve : Default.Curve,
        Bar = Enum.IsDefined(Bar) ? Bar : Default.Bar,
        SoundVolume = Math.Clamp(SoundVolume, 0, 100),
        BackgroundBrightness = Math.Clamp(BackgroundBrightness, MinBrightness, MaxBrightness),
    };

    /// <summary>
    /// Whether Helios presents as the shell (the Helios desktop with its bar, Work and Play, the dock and the wallpaper)
    /// rather than the classic app Home. Xbox mode and full screen always do; a window on the Windows desktop does too
    /// unless <see cref="ShellInWindow"/> is off (Settings > Desktop > Use the Helios desktop in a window).
    /// </summary>
    public static bool PresentsAsShell(bool xboxModeActive, bool fullScreen, bool shellInWindow) =>
        xboxModeActive || fullScreen || shellInWindow;

    /// <summary>Multiplies every animation duration and spring period.</summary>
    public double DurationScale => Speed switch
    {
        AnimationSpeed.Relaxed => 1.3,
        AnimationSpeed.Snappy => .7,
        _ => 1,
    };

    /// <summary>The scale of the focused tile. Hover always uses a smaller lift.</summary>
    public float FocusScale => Zoom switch
    {
        FocusZoom.Subtle => 1.035f,
        FocusZoom.Large => 1.1f,
        _ => 1.06f,
    };

    /// <summary>How strongly the background art shows, applied on top of the Home layout's own strength.</summary>
    public float BrightnessFactor => BackgroundBrightness / 100f;

    public static string Label(AnimationSpeed speed) => speed switch
    {
        AnimationSpeed.Relaxed => "Relaxed",
        AnimationSpeed.Snappy => "Snappy",
        _ => "Standard",
    };

    public static string Label(TransitionStyle style) => style switch
    {
        TransitionStyle.Slide => "Slide",
        TransitionStyle.Fade => "Fade",
        _ => "Zoom",
    };

    public static string Label(FocusStyle style) => style == FocusStyle.Border ? "Accent border" : "Glow ring";

    public static string Label(FocusZoom zoom) => zoom switch
    {
        FocusZoom.Subtle => "Subtle",
        FocusZoom.Large => "Large",
        _ => "Standard",
    };

    public static string Label(MotionCurve curve) => curve switch
    {
        MotionCurve.Gentle => "Gentle",
        MotionCurve.Expressive => "Expressive",
        MotionCurve.Springy => "Springy",
        MotionCurve.Bouncy => "Bouncy",
        MotionCurve.Crisp => "Crisp",
        _ => "Fluent",
    };

    public static string Label(TileLabels labels) => labels == TileLabels.Focused ? "Focused tile only" : "Always";
}
