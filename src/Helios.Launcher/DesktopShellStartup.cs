using System.Diagnostics;

namespace Helios_Launcher;

internal static class DesktopShellStartup
{
    public const string TaskId = "HeliosDesktopSignIn";

    public static bool TryOpen(out string? error, bool signIn = false)
    {
        var executable = Path.Combine(AppContext.BaseDirectory, "HeliosDesktop", "helios-gpui-shell.exe");
        if (!File.Exists(executable))
        {
            error = "This launcher build does not include Helios Desktop.";
            return false;
        }
        try
        {
            var start = new ProcessStartInfo(executable) { UseShellExecute = false };
            start.ArgumentList.Add(signIn ? "--sign-in" : "--windowed");
            start.ArgumentList.Add("--data-dir");
            start.ArgumentList.Add(MainWindow.GetDataDirectory());
            using var process = Process.Start(start);
            error = process is null ? "Could not start Helios Desktop." : null;
            return error is null;
        }
        catch (Exception exception) when (exception is IOException or InvalidOperationException
            or UnauthorizedAccessException or System.ComponentModel.Win32Exception)
        {
            error = $"Could not start Helios Desktop. {exception.Message}";
            return false;
        }
    }
}
