using System.Text;

namespace Helios_Launcher.Windows;

internal static class TerminalToolLaunch
{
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

    internal static void Open(string command)
    {
        string executable = FindCommand(command)
            ?? throw new FileNotFoundException($"{command} is no longer on PATH. Refresh the library after reinstalling it.");
        string powershell = Path.Combine(Environment.SystemDirectory, @"WindowsPowerShell\v1.0\powershell.exe");
        string invocation = "& '" + executable.Replace("'", "''", StringComparison.Ordinal) + "'";
        string encoded = Convert.ToBase64String(Encoding.Unicode.GetBytes(invocation));
        GameLaunch.Open(powershell, Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            $"-NoLogo -NoProfile -NoExit -EncodedCommand {encoded}");
    }
}
