using System.Diagnostics;
using System.Text;

namespace Helios_Launcher.Windows;

internal static class TerminalToolLaunch
{
    private static readonly string PowerShell = Path.Combine(Environment.SystemDirectory, @"WindowsPowerShell\v1.0\powershell.exe");

    internal static string? FindCommand(string command)
    {
        string path = Environment.GetEnvironmentVariable("PATH") ?? string.Empty;
        foreach (string entry in path.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            string directory = Environment.ExpandEnvironmentVariables(entry.Trim('"'));
            if (!Path.IsPathFullyQualified(directory) || directory.StartsWith(@"\\", StringComparison.Ordinal))
                continue;
            foreach (string extension in new[] { ".exe", ".cmd" })
            {
                string candidate = Path.Combine(directory, command + extension);
                if (File.Exists(candidate))
                    return candidate;
            }
        }
        return null;
    }

    internal static void OpenShell(string workingDirectory) => StartShell(workingDirectory);

    internal static void Open(string command, string? workingDirectory = null)
    {
        string executable = FindCommand(command)
            ?? throw new FileNotFoundException($"{command} is no longer on PATH. Refresh the library after reinstalling it.");
        string invocation = "& '" + executable.Replace("'", "''", StringComparison.Ordinal) + "'";
        string encoded = Convert.ToBase64String(Encoding.Unicode.GetBytes(invocation));
        if (workingDirectory is null)
            GameLaunch.Open(PowerShell, Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                $"-NoLogo -NoProfile -NoExit -EncodedCommand {encoded}");
        else
            StartShell(workingDirectory, encoded);
    }

    private static void StartShell(string workingDirectory, string? encodedCommand = null)
    {
        var start = new ProcessStartInfo(PowerShell)
        {
            UseShellExecute = false,
            WorkingDirectory = workingDirectory,
        };
        start.ArgumentList.Add("-NoLogo");
        start.ArgumentList.Add("-NoProfile");
        if (encodedCommand is not null)
        {
            start.ArgumentList.Add("-NoExit");
            start.ArgumentList.Add("-EncodedCommand");
            start.ArgumentList.Add(encodedCommand);
        }
        using var process = Process.Start(start) ?? throw new InvalidOperationException("Windows could not start the terminal.");
    }
}
