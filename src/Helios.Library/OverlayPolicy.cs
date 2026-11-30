namespace Helios.Library;

/// <summary>Where an Xbox button press (or the overlay hotkey) should go, given what is in the foreground.</summary>
public enum OverlayRoute
{
    /// <summary>Nothing to do: the desktop, the Windows shell, or an ordinary windowed app.</summary>
    None,
    /// <summary>Helios itself is in front: the Xbox button returns to Home.</summary>
    Helios,
    /// <summary>A Steam game or the Steam client is in front: Steam's own overlay handles the button.</summary>
    Steam,
    /// <summary>Any other game is in front: open the Helios overlay over it.</summary>
    Game,
    /// <summary>
    /// A desktop app (an editor, a browser, T3 Code) is in front in Xbox mode: the Xbox button opens the app switcher,
    /// which also leads back to Helios. On the desktop, ordinary windows keep the button for Game Bar.
    /// </summary>
    App,
}

/// <summary>A snapshot of the foreground window, as much as Windows lets Helios read about it.</summary>
public sealed record ForegroundApp(
    bool IsHelios,
    string? ProcessPath,
    bool CoversMonitor,
    bool IsSessionProcess = false,
    GameSource? SessionSource = null,
    bool IsKnownApp = false);

public static class OverlayPolicy
{
    public const string SettingKey = "overlay";

    // Windows shell surfaces that can take the foreground but are never a game.
    private static readonly HashSet<string> ShellProcesses = new(StringComparer.OrdinalIgnoreCase)
    {
        "explorer.exe", "SearchHost.exe", "SearchApp.exe", "StartMenuExperienceHost.exe", "ShellExperienceHost.exe",
        "ShellHost.exe", "LockApp.exe", "TextInputHost.exe", "GameBar.exe", "GameBarFTServer.exe", "GameBarElevatedFT_Alias.exe",
        "XboxPcAppFT.exe", "Taskmgr.exe", "SystemSettings.exe", "ScreenClippingHost.exe", "SnippingTool.exe", "dwm.exe",
    };

    private static readonly HashSet<string> SteamClientProcesses = new(StringComparer.OrdinalIgnoreCase)
    {
        "steam.exe", "steamwebhelper.exe", "gameoverlayui.exe", "gameoverlayui64.exe", "steamservice.exe",
    };

    public static OverlayRoute Route(ForegroundApp app, bool xboxMode = false)
    {
        if (app.IsHelios)
            return OverlayRoute.Helios;
        if (IsSteam(app.ProcessPath) || (app.IsSessionProcess && app.SessionSource == GameSource.Steam))
            return OverlayRoute.Steam;
        if (app.IsSessionProcess)
            return OverlayRoute.Game;
        if (IsShell(app.ProcessPath))
            return OverlayRoute.None;
        // Games run full screen or borderless on the whole monitor; ordinary windowed apps keep their own shortcuts.
        if (app.CoversMonitor && !app.IsKnownApp)
            return OverlayRoute.Game;
        return xboxMode && !string.IsNullOrEmpty(app.ProcessPath) ? OverlayRoute.App : OverlayRoute.None;
    }

    /// <summary>
    /// True for the Steam client and for anything Steam installed. Steam injects its overlay into every game in a
    /// Steam library folder, including ones launched outside Steam.
    /// </summary>
    public static bool IsSteam(string? processPath)
    {
        if (string.IsNullOrEmpty(processPath))
            return false;
        string normalized = processPath.Replace('/', '\\');
        return normalized.Contains(@"\steamapps\common\", StringComparison.OrdinalIgnoreCase)
            || SteamClientProcesses.Contains(Path.GetFileName(normalized));
    }

    public static bool IsShell(string? processPath) =>
        !string.IsNullOrEmpty(processPath) && ShellProcesses.Contains(Path.GetFileName(processPath.Replace('/', '\\')));

    /// <summary>
    /// Whether a newly focused process can be the game Helios just launched. The Steam client, the shell and Helios
    /// often take the foreground for a moment before the game window appears.
    /// </summary>
    public static bool CanBeSession(GameSource source, string? processPath, bool isHelios, TimeSpan sinceLaunch)
    {
        if (isHelios || string.IsNullOrEmpty(processPath) || sinceLaunch < TimeSpan.Zero || sinceLaunch > TimeSpan.FromMinutes(3))
            return false;
        if (IsShell(processPath) || SteamClientProcesses.Contains(Path.GetFileName(processPath.Replace('/', '\\'))))
            return false;
        // A Steam launch must end in a Steam-installed game, not a launcher window from some other app.
        return source != GameSource.Steam || IsSteam(processPath);
    }

    /// <summary>The play-time line in the overlay.</summary>
    public static string PlayTime(TimeSpan elapsed)
    {
        if (elapsed < TimeSpan.FromMinutes(1))
            return "Just started";
        if (elapsed < TimeSpan.FromHours(1))
            return $"Playing for {(int)elapsed.TotalMinutes} min";
        int hours = (int)elapsed.TotalHours;
        int minutes = elapsed.Minutes;
        return minutes == 0 ? $"Playing for {hours} h" : $"Playing for {hours} h {minutes} min";
    }
}
