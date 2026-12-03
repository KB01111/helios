using System.Text.Json;

namespace Helios.Library;

/// <summary>How Helios mode replaces the Windows UI on this PC.</summary>
public enum HeliosModeRoute
{
    /// <summary>
    /// Windows' own Xbox mode (gaming full screen experience) with Helios as its home: Explorer's taskbar and desktop
    /// go away and Windows applies its background-process limits. The proper way out of the Windows UI.
    /// </summary>
    XboxMode,
    /// <summary>Xbox mode is unavailable (or Helios cannot be its home): Helios covers the screen as the shell instead.</summary>
    FullScreen,
}

/// <summary>What one switch into or out of Helios mode writes.</summary>
/// <param name="Route">How Helios takes over (entering) or took over (leaving).</param>
/// <param name="HomeApp">The GamingHomeApp value to write, or null to leave it alone.</param>
/// <param name="ClearHome">Delete GamingHomeApp (Windows had none before Helios mode set it).</param>
/// <param name="Saved">What to remember, so leaving restores exactly what entering changed.</param>
public sealed record HeliosModeChange(HeliosModeRoute Route, string? HomeApp, bool ClearHome, HeliosModeSession Saved);

/// <summary>
/// Helios mode, switched on from Helios on the Windows desktop: the Windows UI is replaced by Helios until you return to
/// Windows. Where Windows has Xbox mode, Helios becomes the Xbox mode home for the session (when it is not already) and
/// asks Windows for Xbox mode, so the Windows shell itself steps aside rather than being covered by a window. Leaving
/// (Helios's button, Win+F11 or Game Bar, a crash, a restart) puts the previous home back. Unlike
/// <see cref="DesktopReplacement"/> this never touches sign-in: it is for this session only. Pure, so every path is
/// unit-tested; the shell applies the result.
/// </summary>
/// <param name="Active">Helios mode is on (and may need undoing).</param>
/// <param name="Route">How Helios took over.</param>
/// <param name="ChangedHome">Entering wrote GamingHomeApp, so leaving should restore it.</param>
/// <param name="PreviousHome">GamingHomeApp before Helios mode, or null when Windows had none.</param>
public sealed record HeliosModeSession(bool Active = false, HeliosModeRoute Route = HeliosModeRoute.XboxMode,
    bool ChangedHome = false, string? PreviousHome = null)
{
    public const string SettingKey = "heliosMode";
    private const int MaxJsonLength = 4 * 1024;

    public static HeliosModeSession Off { get; } = new();

    public string ToJson() => JsonSerializer.Serialize(this, SettingsJson.Default.HeliosModeSession);

    public static HeliosModeSession FromJson(string? json)
    {
        if (string.IsNullOrWhiteSpace(json) || json.Length > MaxJsonLength)
            return Off;
        try
        {
            return JsonSerializer.Deserialize(json, SettingsJson.Default.HeliosModeSession) ?? Off;
        }
        catch (JsonException)
        {
            return Off;
        }
    }

    /// <summary>
    /// Xbox mode only when Windows can switch to it and will show Helios there: Helios is the home already, or Helios
    /// has a package identity to become it. Otherwise Xbox mode would open someone else's home, so cover the screen.
    /// </summary>
    public static HeliosModeRoute ChooseRoute(GamingHomeState home, string? heliosAppId, bool? xboxModeSupported, bool canSetXboxMode) =>
        xboxModeSupported != false && canSetXboxMode && (home.IsHelios || heliosAppId is not null)
            ? HeliosModeRoute.XboxMode
            : HeliosModeRoute.FullScreen;

    /// <summary>What entering Helios mode writes.</summary>
    public static HeliosModeChange Enter(GamingHomeState home, string? heliosAppId, bool? xboxModeSupported, bool canSetXboxMode)
    {
        var route = ChooseRoute(home, heliosAppId, xboxModeSupported, canSetXboxMode);
        if (route == HeliosModeRoute.FullScreen)
            return new HeliosModeChange(route, null, false, new HeliosModeSession(true, route));
        // Already the home (Windows Settings, or "Use Helios instead of the Windows desktop"): nothing to undo later.
        if (home.IsHelios)
            return new HeliosModeChange(route, null, false, new HeliosModeSession(true, route));
        return new HeliosModeChange(route, heliosAppId, false,
            new HeliosModeSession(true, route, ChangedHome: true, PreviousHome: home.HomeApp));
    }

    /// <summary>
    /// What leaving Helios mode writes. A home picked in Windows Settings since stays picked, and the permanent
    /// desktop replacement keeps Helios as home: both are someone else's choice now.
    /// </summary>
    public HeliosModeChange Leave(GamingHomeState home, bool desktopReplacementEnabled)
    {
        if (!Active || !ChangedHome || !home.IsHelios || desktopReplacementEnabled)
            return new HeliosModeChange(Route, null, false, Off);
        return new HeliosModeChange(Route, PreviousHome, PreviousHome is null, Off);
    }

    /// <summary>
    /// At startup: a session left over from a crash, a restart or a power loss that skipped the way out. Windows is on
    /// its own desktop again, so the session's changes are undone. Not when Windows opened Helios as the home, or Xbox
    /// mode is (still) running: then Helios mode is simply continuing.
    /// </summary>
    public bool IsStale(bool? xboxModeActive, bool launchedAsHome) =>
        Active && !launchedAsHome && (Route == HeliosModeRoute.FullScreen || xboxModeActive == false);
}
