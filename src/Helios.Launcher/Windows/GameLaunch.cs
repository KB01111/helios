using System.Diagnostics;
using Helios.Library;
using Windows.Management.Deployment;

namespace Helios_Launcher.Windows;

internal enum GameLaunchOutcome { HandoffAccepted, WindowObserved }

internal static class GameLaunch
{
    /// <param name="maximize">Ask desktop apps to open maximized (Xbox mode shows one app at a time).</param>
    internal static async Task<(GameLaunchOutcome Outcome, Process? ManualProcess)> StartAsync(GameEntry game, bool maximize = false)
    {
        if (!game.IsAvailable || !GameEntry.IsValidTarget(game.Source, game.Target))
            throw new InvalidOperationException("This game is unavailable. Refresh the library or add it again.");

        switch (game.Source)
        {
            case GameSource.Steam:
                Open($"steam://rungameid/{game.Target}");
                break;
            case GameSource.Windows:
                await ActivateAppAsync(game.Target);
                break;
            case GameSource.Manual:
                if (!File.Exists(game.Target))
                    throw new FileNotFoundException("The game moved or its drive is disconnected. Add it again from its new location.");
                var manualProcess = Start(game.Target, Path.GetDirectoryName(game.Target));
                return (manualProcess is not null && string.Equals(Path.GetExtension(game.Target), ".exe", StringComparison.OrdinalIgnoreCase)
                    && await ObserveWindowAsync(manualProcess) ? GameLaunchOutcome.WindowObserved : GameLaunchOutcome.HandoffAccepted,
                    manualProcess);
            case GameSource.App when GameEntry.IsPackagedTarget(game.Target):
                await ActivateAppAsync(game.Target);
                break;
            case GameSource.App when ProductivityApps.TerminalCommand(game.Target) is { } command:
                TerminalToolLaunch.Open(command);
                break;
            case GameSource.App:
                if (!File.Exists(game.Target))
                    throw new FileNotFoundException("The app moved or was uninstalled. Refresh the library or add it again.");
                using (var process = Start(game.Target, Path.GetDirectoryName(game.Target), maximize))
                {
                    if (process is not null && string.Equals(Path.GetExtension(game.Target), ".exe", StringComparison.OrdinalIgnoreCase)
                        && await ObserveWindowAsync(process))
                        return (GameLaunchOutcome.WindowObserved, null);
                }
                break;
        }
        return (GameLaunchOutcome.HandoffAccepted, null);
    }

    internal static void Open(string target, string? workingDirectory = null)
    {
        using var process = Start(target, workingDirectory);
    }

    /// <summary>Starts a program with arguments through the shell, for example explorer.exe with a shell: path.</summary>
    internal static void Open(string target, string? workingDirectory, string arguments)
    {
        var start = new ProcessStartInfo(target, arguments) { UseShellExecute = true };
        if (workingDirectory is not null)
            start.WorkingDirectory = workingDirectory;
        using var process = Process.Start(start);
    }

    private static Process? Start(string target, string? workingDirectory, bool maximize = false)
    {
        var start = new ProcessStartInfo(target) { UseShellExecute = true };
        if (maximize)
            start.WindowStyle = ProcessWindowStyle.Maximized;
        if (workingDirectory is not null)
            start.WorkingDirectory = workingDirectory;
        return Process.Start(start);
    }

    private static async Task<bool> ObserveWindowAsync(Process process)
    {
        try
        {
            for (int attempt = 0; attempt < 4; attempt++)
            {
                process.Refresh();
                if (process.HasExited)
                    return false;
                if (process.MainWindowHandle != 0)
                    return true;
                if (attempt < 3)
                    await Task.Delay(150);
            }
        }
        catch (Exception error) when (error is InvalidOperationException or System.ComponentModel.Win32Exception)
        {
            // Shell execution succeeded. Window observation is best-effort.
        }
        return false;
    }

    internal static async Task ActivateAppAsync(string appId)
    {
        string family = appId[..appId.IndexOf('!')];
        var manager = new PackageManager();
        foreach (var package in manager.FindPackagesForUser(string.Empty, family))
        {
            if (package.IsResourcePackage || package.IsBundle)
                continue;
            foreach (var entry in await package.GetAppListEntriesAsync())
            {
                if (!string.Equals(entry.AppUserModelId, appId, StringComparison.OrdinalIgnoreCase))
                    continue;
                if (!await entry.LaunchAsync())
                    throw new InvalidOperationException("Windows did not accept the app launch.");
                return;
            }
        }

        throw new InvalidOperationException("Windows no longer lists this title. Refresh the library or reinstall it.");
    }
}
