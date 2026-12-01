namespace Helios.Library;

/// <summary>Which of the two Helios environments is running.</summary>
public enum SessionKind
{
    /// <summary>Windows Xbox mode (the gaming full screen experience): full-screen apps, logical workspaces.</summary>
    XboxWorkspace,
    /// <summary>The traditional Windows desktop: ordinary windows and window layouts.</summary>
    DesktopWorkspace,
}

/// <summary>What Helios can say about the reboot-based Xbox mode optimizations.</summary>
public enum OptimizationStatus
{
    /// <summary>Xbox mode is not set to start at sign-in, so Windows has no optimized startup to apply.</summary>
    NotConfigured,
    /// <summary>
    /// Helios is the selected home and Xbox mode starts at sign-in. Windows decides what it actually limits; Helios
    /// has no API to confirm it, so this is never reported as verified.
    /// </summary>
    ConfiguredUnverified,
    /// <summary>Windows said a change only applies after a restart.</summary>
    RestartRequired,
}

/// <summary>A tri-state fact: Windows reported yes or no, or did not report it.</summary>
public enum Fact { Unknown, No, Yes }

/// <summary>
/// The raw facts Helios reads from Windows, each from its own source. They are deliberately kept apart: full-screen
/// presentation is not Xbox mode, registration is not selection, and a configured startup is not a verified
/// optimization.
/// </summary>
/// <param name="XboxModeActive">IsGamingFullScreenExperienceActive, or null when the API is missing.</param>
/// <param name="XboxModeSupported">IsGamingFullScreenExperienceSupported, or null when the API is missing.</param>
/// <param name="Registered">Helios is in the windows.gamingApp extension catalog, or null when unknown.</param>
/// <param name="Home">The per-user GamingConfiguration values.</param>
/// <param name="RestartRequired">Windows answered a mode change with ERROR_FAIL_NOACTION_REBOOT this session.</param>
public sealed record SessionFacts(bool? XboxModeActive, bool? XboxModeSupported, bool? Registered, GamingHomeState Home, bool RestartRequired);

/// <summary>One line of the Xbox mode status shown in Settings and the Control Center.</summary>
public sealed record StatusLine(string Label, string Value, Fact State);

/// <summary>Interprets <see cref="SessionFacts"/> without overstating anything.</summary>
public sealed record SessionEnvironment(SessionFacts Facts)
{
    public SessionKind Kind => Facts.XboxModeActive == true ? SessionKind.XboxWorkspace : SessionKind.DesktopWorkspace;

    public Fact XboxModeActive => ToFact(Facts.XboxModeActive);

    public Fact Registered => ToFact(Facts.Registered);

    /// <summary>Selected as home. Unknown when Windows has no home value; Helios never guesses from past activations.</summary>
    public Fact Selected => Facts.Home.HomeApp is null ? Fact.Unknown : Facts.Home.IsHelios ? Fact.Yes : Fact.No;

    public Fact StartupConfigured => ToFact(Facts.Home.StartupToHome);

    public OptimizationStatus Optimization =>
        Facts.RestartRequired ? OptimizationStatus.RestartRequired
        : Facts.Home.StartupToHome == true && Facts.Home.IsHelios ? OptimizationStatus.ConfiguredUnverified
        : OptimizationStatus.NotConfigured;

    /// <summary>The status rows, in the order a person reasons about them.</summary>
    public IReadOnlyList<StatusLine> Describe() =>
    [
        new("Environment", Kind == SessionKind.XboxWorkspace ? "Xbox Workspace" : "Desktop Workspace", Fact.Yes),
        new("Xbox mode", Facts.XboxModeActive switch
        {
            true => "On",
            false when Facts.XboxModeSupported == false => "Not available on this PC",
            false => "Off",
            null => "Not reported by this Windows build",
        }, XboxModeActive),
        new("Registered as a gaming home", Facts.Registered switch
        {
            true => "Yes",
            false => "No. Reinstall the package to restore it.",
            null => "Unknown",
        }, Registered),
        new("Selected as the gaming home", Selected switch
        {
            Fact.Yes => "Helios",
            Fact.No => $"No, {Facts.Home.HomeDisplayName} is selected",
            _ => Facts.Home.ObservedAsHome ? "Not reported (Windows has opened Helios as home before)" : "Not reported",
        }, Selected),
        new("Xbox mode at sign-in", Facts.Home.StartupToHome switch
        {
            true => "On",
            false => "Off",
            null => "Not configured",
        }, StartupConfigured),
        new("Startup optimizations", Optimization switch
        {
            OptimizationStatus.RestartRequired => "Restart required to apply",
            OptimizationStatus.ConfiguredUnverified => "Configured. Windows applies them after a restart into Xbox mode; Helios cannot verify them.",
            _ => "Not configured",
        }, Optimization == OptimizationStatus.ConfiguredUnverified ? Fact.Unknown : Fact.No),
        new("Restart required", Facts.RestartRequired ? "Yes" : "No", Facts.RestartRequired ? Fact.Yes : Fact.No),
    ];

    private static Fact ToFact(bool? value) => value switch { true => Fact.Yes, false => Fact.No, null => Fact.Unknown };
}
