using System.Text.Json;

namespace Helios.Library;

/// <summary>Where "Use Helios instead of the Windows desktop" stands right now.</summary>
public enum ReplacementStatus
{
    /// <summary>Not turned on in Helios.</summary>
    Off,
    /// <summary>Helios is the home, Xbox mode starts at sign-in and is running now: there is no Windows desktop.</summary>
    Active,
    /// <summary>Configured, but this session is on the Windows desktop. The next sign-in (or Enter Xbox mode) takes over.</summary>
    NextSignIn,
    /// <summary>Configured, but Xbox mode is not available here: the sign-in task opens Helios full screen instead.</summary>
    SignInTaskOnly,
    /// <summary>Turned on in Helios, but the home app or the startup setting was changed in Windows Settings since.</summary>
    Overridden,
}

/// <summary>The registry values and sign-in task state one switch of the setting applies.</summary>
/// <param name="HomeApp">The GamingHomeApp value to write, or null to leave it alone.</param>
/// <param name="StartupToHome">The StartupToGamingHome value to write; null with <paramref name="ClearStartup"/> deletes it.</param>
/// <param name="ClearStartup">Delete StartupToGamingHome (it was not set before Helios turned it on).</param>
/// <param name="ClearHome">Delete GamingHomeApp (Windows had none before Helios turned it on).</param>
/// <param name="SignInTask">Turn the Helios sign-in task on (true), off (false) or leave it (null).</param>
/// <param name="Saved">What to remember, so the opposite switch restores exactly what was there.</param>
public sealed record ReplacementChange(string? HomeApp, bool? StartupToHome, bool ClearStartup, bool? SignInTask, DesktopReplacement Saved, bool ClearHome = false);

/// <summary>
/// "Use Helios instead of the Windows desktop": the one switch that makes Helios the shell. Turning it on selects Helios
/// as the Xbox mode home, makes Windows start in Xbox mode at sign-in, and turns on the Helios sign-in task as a backstop
/// (it opens Helios full screen where Xbox mode is unavailable, and asks Windows for Xbox mode when a sign-in lands on
/// the desktop anyway). Turning it off puts back the previous home and startup values, and only turns off the sign-in
/// task if this switch turned it on. Pure, so every path is unit-tested; the shell applies the result.
/// </summary>
/// <param name="Enabled">Turned on in Helios.</param>
/// <param name="PreviousHome">GamingHomeApp before Helios took over, or null when Windows had none.</param>
/// <param name="PreviousStartup">StartupToGamingHome before Helios took over, or null when it was not set.</param>
/// <param name="EnabledSignInTask">The sign-in task was off and this switch turned it on.</param>
/// <param name="HomeWasUnset">GamingHomeApp did not exist before Helios took over (so turning off deletes it again).</param>
/// <param name="ChangedStartup">This switch wrote StartupToGamingHome; false where Xbox mode was unsupported and it was left alone.</param>
public sealed record DesktopReplacement(bool Enabled = false, string? PreviousHome = null, bool? PreviousStartup = null,
    bool EnabledSignInTask = false, bool HomeWasUnset = false, bool ChangedStartup = true)
{
    public const string SettingKey = "desktopReplacement";
    private const int MaxJsonLength = 4 * 1024;

    public static DesktopReplacement Off { get; } = new();

    // The home can be restored while Windows still controls the sign-in task.
    public static DesktopReplacement PendingStartupCleanup { get; } = new(EnabledSignInTask: true);

    public string ToJson() => JsonSerializer.Serialize(this, SettingsJson.Default.DesktopReplacement);

    public static DesktopReplacement FromJson(string? json)
    {
        if (string.IsNullOrWhiteSpace(json) || json.Length > MaxJsonLength)
            return Off;
        try
        {
            return JsonSerializer.Deserialize(json, SettingsJson.Default.DesktopReplacement) ?? Off;
        }
        catch (JsonException)
        {
            return Off;
        }
    }

    /// <summary>What turning the switch on writes.</summary>
    /// <param name="home">The current GamingConfiguration values.</param>
    /// <param name="heliosAppId">Helios's AUMID.</param>
    /// <param name="xboxModeSupported">IsGamingFullScreenExperienceSupported; null when the API is missing.</param>
    /// <param name="signInTaskOn">The Helios sign-in task is already on.</param>
    public static ReplacementChange Enable(GamingHomeState home, string heliosAppId, bool? xboxModeSupported, bool signInTaskOn)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(heliosAppId);
        // Re-enabling over an existing takeover keeps the original values, never Helios's own.
        string? previousHome = home.IsHelios ? null : home.HomeApp;
        bool xbox = xboxModeSupported != false;
        return new ReplacementChange(
            HomeApp: heliosAppId,
            // Where Xbox mode does not exist, StartupToGamingHome would do nothing; leave Windows' value alone.
            StartupToHome: xbox ? true : null,
            ClearStartup: false,
            SignInTask: signInTaskOn ? null : true,
            Saved: new DesktopReplacement(true, previousHome, xbox ? home.StartupToHome : null, !signInTaskOn,
                HomeWasUnset: !home.IsHelios && home.HomeApp is null, ChangedStartup: xbox));
    }

    /// <summary>What turning the switch off writes. Values changed in Windows Settings since are left alone.</summary>
    public ReplacementChange Disable(GamingHomeState home)
    {
        if (!Enabled)
            return new ReplacementChange(null, null, false, EnabledSignInTask ? false : null, Off);
        // Only undo what is still Helios's doing: a home picked in Windows Settings since stays picked.
        bool clearHome = home.IsHelios && HomeWasUnset;
        // No recorded home (Helios was already the home when this was turned on) falls back to the Xbox app.
        string? restoreHome = home.IsHelios && !clearHome ? PreviousHome ?? GamingHomeState.XboxAppId : null;
        // A startup value this switch never wrote is not its to restore.
        bool restoreStartup = ChangedStartup && home.IsHelios && home.StartupToHome == true;
        return new ReplacementChange(
            HomeApp: restoreHome,
            StartupToHome: restoreStartup ? PreviousStartup : null,
            ClearStartup: restoreStartup && PreviousStartup is null,
            SignInTask: EnabledSignInTask ? false : null,
            Saved: Off,
            ClearHome: clearHome);
    }

    /// <summary>Where the takeover stands, from the saved switch and what Windows reports now.</summary>
    public ReplacementStatus Status(GamingHomeState home, bool? xboxModeActive, bool? xboxModeSupported)
    {
        if (!Enabled)
            return ReplacementStatus.Off;
        if (xboxModeSupported == false)
            return ReplacementStatus.SignInTaskOnly;
        if (!home.IsHelios || home.StartupToHome != true)
            return ReplacementStatus.Overridden;
        return xboxModeActive == true ? ReplacementStatus.Active : ReplacementStatus.NextSignIn;
    }

    /// <summary>
    /// A sign-in that landed on the Windows desktop while the switch is on (a restart that skipped Xbox mode, a build
    /// that ignored the startup value): Helios asks Windows for Xbox mode once, so the desktop never stays in front.
    /// Not when the home app or the startup value was changed in Windows Settings since: that choice wins.
    /// </summary>
    public bool ShouldEnterXboxMode(LaunchRequest launch, GamingHomeState home, bool? xboxModeActive, bool canSetXboxMode) =>
        Enabled && launch.FromStartupTask && xboxModeActive == false && canSetXboxMode
        && home.IsHelios && home.StartupToHome == true;

    public static string Describe(ReplacementStatus status) => status switch
    {
        ReplacementStatus.Active => "Helios is your desktop. Windows starts in Xbox mode with Helios as home at every sign-in.",
        ReplacementStatus.NextSignIn => "Helios takes over at the next sign-in. Choose Enter Xbox mode to switch now.",
        ReplacementStatus.SignInTaskOnly => "Xbox mode is not available on this PC, so Helios opens full screen at sign-in instead.",
        ReplacementStatus.Overridden => "The home app or startup was changed in Windows Settings. Turn this off and on again to take over.",
        _ => "Windows shows its own desktop and taskbar. Turn this on to make Helios the shell.",
    };
}
