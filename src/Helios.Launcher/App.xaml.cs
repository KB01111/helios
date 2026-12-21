using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;

namespace Helios_Launcher;

public partial class App : Application
{
    private MainWindow? _window;
    private PendingLaunch Activations { get; init; } = new();

    public App()
    {
        InitializeComponent();
        UnhandledException += (_, args) =>
        {
            LogCrash("ui", args.Exception);
            // Recoverable operation failures are handled at their call sites. Let Windows recover a broken shell.
        };
        TaskScheduler.UnobservedTaskException += (_, args) =>
        {
            LogCrash("task", args.Exception);
            args.SetObserved();
        };
        // Background-thread crashes cannot be stopped; the log and restart registration (Power) cover them.
        AppDomain.CurrentDomain.UnhandledException += (_, args) => LogCrash("fatal", args.ExceptionObject as Exception);
    }

    private static void LogCrash(string kind, Exception? error)
    {
        try
        {
            string directory = MainWindow.GetDataDirectory();
            DiagnosticsLog.Append(Path.Combine(directory, "crash.log"),
                $"{DateTimeOffset.UtcNow:O} {kind} {error?.GetType().FullName}: {error?.Message} | {error?.StackTrace}", 128 * 1024);
            // The next start loads no optional plugins (Settings → Plugins explains why), then returns to normal.
            if (kind is "ui" or "fatal")
                File.WriteAllText(Path.Combine(directory, Dashboard.RecoveryMarker), DateTimeOffset.UtcNow.ToString("O"));
        }
        catch (Exception logging) when (logging is IOException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException)
        {
            System.Diagnostics.Debug.WriteLine(logging.Message);
        }
    }

    private static void LogStartupError(string? error)
    {
        try
        {
            DiagnosticsLog.Append(Path.Combine(MainWindow.GetDataDirectory(), "activation.log"),
                $"{DateTimeOffset.UtcNow:O} desktopShellStartup=failed error={error ?? "unknown"}", 128 * 1024);
        }
        catch (Exception logging) when (logging is IOException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException)
        {
            System.Diagnostics.Debug.WriteLine(logging.Message);
        }
    }

    [STAThread]
    private static void Main()
    {
        WinRT.ComWrappersSupport.InitializeComWrappers();
        var activation = AppInstance.GetCurrent().GetActivatedEventArgs();
        if (activation.Data is global::Windows.ApplicationModel.Activation.IStartupTaskActivatedEventArgs startup
            && startup.TaskId == DesktopShellStartup.TaskId)
        {
            if (XboxMode.IsActive() != true && !DesktopShellStartup.TryOpen(out string? error, signIn: true))
                LogStartupError(error);
            return;
        }
        var primary = AppInstance.FindOrRegisterForKey("HeliosLauncher");
        // Headless inspection runs beside any Helios already open, and never hands it the foreground.
        if (!primary.IsCurrent && !Inspection.Enabled)
        {
            NativeWindow.AllowForeground(primary.ProcessId);
            Task.Run(async () => await primary.RedirectActivationToAsync(activation)).GetAwaiter().GetResult();
            return;
        }

        var activations = new PendingLaunch();
        DispatcherQueue? dispatcher = null;
        App? app = null;
        primary.Activated += (_, args) =>
        {
            activations.Offer(ReadLaunch(args));
            Volatile.Read(ref dispatcher)?.TryEnqueue(() => app?.DrainActivations());
        };

        Start(_ =>
        {
            var queue = DispatcherQueue.GetForCurrentThread();
            SynchronizationContext.SetSynchronizationContext(new DispatcherQueueSynchronizationContext(queue));
            app = new App { Launch = ReadLaunch(activation), Activations = activations };
            Volatile.Write(ref dispatcher, queue);
        });
    }

    private LaunchRequest Launch { get; init; } = LaunchRequest.Default;

    /// <summary>Game Bar Home and Library arrive as protocol activations (windows.gaming:///home or ///library).</summary>
    private static LaunchRequest ReadLaunch(AppActivationArguments args) => LaunchRequest.Parse(
        args.Kind.ToString(),
        (args.Data as global::Windows.ApplicationModel.Activation.IProtocolActivatedEventArgs)?.Uri?.OriginalString);

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        var redirected = Activations.Take();
        var launch = redirected is { HasDestination: true } ? redirected : Launch;
        _window = new MainWindow(launch);
        if (Inspection.Enabled)
            _window.AppWindow.Show(false); // Headless inspection never takes the foreground.
        else
            _window.Activate();
        DrainActivations();
    }

    private void DrainActivations()
    {
        if (_window is { } window && Activations.Take() is { } launch)
            window.BringToFront(launch);
    }
}
