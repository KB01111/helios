using System.Diagnostics;
using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Windows.Storage;
using Windows.Graphics;
using WinRT.Interop;

namespace Helios_Launcher;

public sealed partial class MainWindow : Window
{
    private readonly nint _handle;
    private readonly XboxMode _xboxMode = new();
    private readonly DateTime _processStarted;
    internal string DataDirectory { get; }
    internal bool IsFullScreen => AppWindow.Presenter.Kind == AppWindowPresenterKind.FullScreen;

    private bool _closeAllowed;

    /// <summary>Raised on the UI thread when Windows enters or leaves Xbox mode.</summary>
    internal event Action? XboxModeChanged;

    /// <summary>
    /// Raised when something (Alt+F4, the taskbar) tries to close Helios while it is the Xbox mode home. The close is
    /// cancelled; the dashboard offers the desktop or power options instead of leaving an empty session.
    /// </summary>
    internal event Action? CloseBlocked;

    internal MainWindow(LaunchRequest launch)
    {
        InitializeComponent();
        using var process = Process.GetCurrentProcess();
        _processStarted = process.StartTime;
        _handle = WindowNative.GetWindowHandle(this);
        AppWindow.SetIcon("Assets/AppIcon.ico");
        AppWindow.TitleBar.PreferredTheme = TitleBarTheme.Dark;
        PaintTitleBar(AppWindow.TitleBar);
        DataDirectory = GetDataDirectory();
        XboxMode.LoadObservedHome(DataDirectory);
        if (launch.FromGamingShell)
            XboxMode.RecordObservedHome(DataDirectory);

        // Read the display mode and theme before the first frame, so Helios opens full screen in its own colors.
        var early = LibraryStore.PeekSettings(Path.Combine(DataDirectory, "library.db"), "fullScreen", "theme", DesktopReplacement.SettingKey,
            "accentRevision", UiPreferences.SettingKey);
        bool desktopFullScreen = early.GetValueOrDefault("fullScreen") != "false"; // Full screen unless turned off.
        // Whether a window on the desktop wears the Helios desktop too, so the first frame is already the right one.
        bool shellInWindow = UiPreferences.FromJson(early.GetValueOrDefault(UiPreferences.SettingKey)).ShellInWindow;
        var dashboard = new Dashboard(this, launch,
            Dashboard.SavedTheme(early.GetValueOrDefault("theme"), early.GetValueOrDefault("accentRevision"), out _), desktopFullScreen,
            shellInWindow);
        Content = dashboard;

        // The windowed size is what F11 or the Settings toggle returns to on the desktop.
        var area = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Primary).WorkArea;
        int width = Math.Min(1440, area.Width);
        int height = Math.Min(900, area.Height);
        AppWindow.MoveAndResize(new RectInt32(area.X + (area.Width - width) / 2, area.Y + (area.Height - height) / 2, width, height));
        // Helios is a console-style home, so it starts full screen. Xbox mode, Game Bar and sign-in launches always do.
        SetFullScreen(desktopFullScreen || launch.FromStartupTask || launch.FromGamingShell || XboxMode.IsActive() == true);
        if (Inspection.Enabled)
            AppWindow.MoveAndResize(Inspection.OffScreen(new RectInt32(0, 0, width, height)));
        Power.SetRestartOnCrash(XboxMode.IsManagedHome());

        var queue = DispatcherQueue;
        _xboxMode.Changed += () => queue.TryEnqueue(() =>
        {
            Power.SetRestartOnCrash(XboxMode.IsManagedHome());
            XboxModeChanged?.Invoke();
        });
        AppWindow.Closing += (_, args) =>
        {
            if (_closeAllowed || !XboxMode.IsManagedHome())
                return;
            args.Cancel = true;
            CloseBlocked?.Invoke();
        };
        Closed += (_, _) =>
        {
            Power.SetRestartOnCrash(false); // A deliberate exit must not bring Helios back.
            _xboxMode.Dispose();
        };
        dashboard.Loaded += (_, _) => XboxMode.WriteActivation(DataDirectory, launch.Describe(), StartupElapsedMilliseconds);
        TakeOverDesktop(launch, DesktopReplacement.FromJson(early.GetValueOrDefault(DesktopReplacement.SettingKey)));
    }

    /// <summary>
    /// With "Use Helios instead of the Windows desktop" on, a sign-in that still landed on the Windows desktop (a
    /// restart that skipped Xbox mode, a build that ignored the startup value) asks Windows for Xbox mode once, so
    /// Helios ends up as the shell rather than a window over Explorer.
    /// </summary>
    private void TakeOverDesktop(LaunchRequest launch, DesktopReplacement replacement)
    {
        if (Inspection.Enabled || !replacement.Enabled || !launch.FromStartupTask)
            return;
        string directory = DataDirectory;
        _ = Task.Run(() =>
        {
            if (!replacement.ShouldEnterXboxMode(launch, XboxMode.ReadHome(), XboxMode.IsActive(), XboxMode.CanSet()))
                return;
            var result = XboxMode.Set(true);
            DiagnosticsLog.Append(Path.Combine(directory, "activation.log"),
                $"{DateTimeOffset.UtcNow:O} activation=StartupTask replacement=enterXboxMode result={result}");
        });
    }

    /// <summary>Closes Helios even in Xbox mode. Only call after the player confirmed it.</summary>
    internal void CloseForReal()
    {
        _closeAllowed = true;
        Close();
    }

    /// <summary>
    /// Sets the window mode. Xbox mode always wins: the home app never leaves full screen there. Returns true when the
    /// mode changed (and <see cref="FullScreenChanged"/> was raised).
    /// </summary>
    internal bool SetFullScreen(bool fullScreen)
    {
        if (Inspection.Enabled)
            fullScreen = false; // Headless inspection keeps the window off-screen.
        else if (XboxMode.IsActive() == true)
            fullScreen = true;
        var kind = fullScreen ? AppWindowPresenterKind.FullScreen : AppWindowPresenterKind.Default;
        if (AppWindow.Presenter.Kind == kind)
            return false;
        AppWindow.SetPresenter(kind);
        FullScreenChanged?.Invoke();
        return true;
    }

    /// <summary>
    /// Leaving Helios mode: hand the screen back to Windows. Helios becomes an ordinary window and minimizes, so the
    /// Windows desktop and taskbar are what is in front, and Helios drops to its background (efficiency) mode.
    /// </summary>
    internal void StepAside()
    {
        if (Inspection.Enabled)
            return;
        SetFullScreen(false);
        if (AppWindow.Presenter is OverlappedPresenter presenter)
            presenter.Minimize();
    }

    /// <summary>Raised on the UI thread after Helios enters or leaves full screen.</summary>
    internal event Action? FullScreenChanged;

    /// <summary>Handles a second activation: Game Bar Home or Library, the Start menu, or helios-launcher://.</summary>
    internal void BringToFront(LaunchRequest launch)
    {
        if (launch.FromGamingShell)
        {
            XboxMode.RecordObservedHome(DataDirectory);
            Power.SetRestartOnCrash(XboxMode.IsManagedHome());
        }
        if (Inspection.Enabled)
        {
            // Headless inspection never takes the foreground: route the request without activating the window.
            (Content as Dashboard)?.ShowRequested(launch);
            XboxMode.WriteActivation(DataDirectory, launch.Describe() + "+redirect", foreground: false);
            return;
        }
        if (XboxMode.IsActive() == true || launch.FromGamingShell)
            SetFullScreen(true);
        Activate();
        bool foreground = NativeWindow.RequestForeground(_handle);
        (Content as Dashboard)?.ShowRequested(launch);
        XboxMode.WriteActivation(DataDirectory, launch.Describe() + "+redirect", foreground: foreground);
    }

    internal long StartupElapsedMilliseconds => (long)(DateTime.Now - _processStarted).TotalMilliseconds;

    /// <summary>Brings Helios forward from its own in-game overlay, which already holds the foreground.</summary>
    internal void BringForward()
    {
        if (XboxMode.IsActive() == true)
            SetFullScreen(true);
        Activate();
        NativeWindow.RequestForeground(_handle);
    }

    /// <summary>
    /// The windowed title bar in the shell's navy rather than the Windows accent, so the window reads as one surface.
    /// Windows keeps the caption buttons' hover and pressed feedback.
    /// </summary>
    private static void PaintTitleBar(AppWindowTitleBar bar)
    {
        var navy = global::Windows.UI.Color.FromArgb(255, 7, 12, 24);
        var text = global::Windows.UI.Color.FromArgb(255, 226, 232, 245);
        var dim = global::Windows.UI.Color.FromArgb(255, 122, 134, 160);
        bar.BackgroundColor = navy;
        bar.InactiveBackgroundColor = navy;
        bar.ForegroundColor = text;
        bar.InactiveForegroundColor = dim;
        bar.ButtonBackgroundColor = navy;
        bar.ButtonInactiveBackgroundColor = navy;
        bar.ButtonForegroundColor = text;
        bar.ButtonInactiveForegroundColor = dim;
        bar.ButtonHoverBackgroundColor = global::Windows.UI.Color.FromArgb(255, 24, 36, 64);
        bar.ButtonHoverForegroundColor = text;
        bar.ButtonPressedBackgroundColor = global::Windows.UI.Color.FromArgb(255, 32, 48, 84);
        bar.ButtonPressedForegroundColor = text;
    }

    internal static string GetDataDirectory()
    {
        // Off-screen integration runs can share a scratch profile with GPUI and the CLI.
        // A normal launch always uses the Windows-owned location.
        if (Inspection.Enabled && Environment.GetEnvironmentVariable("HELIOS_DATA_DIR") is { } scratch
            && Path.IsPathFullyQualified(scratch) && Directory.Exists(scratch))
            return scratch;
        try
        {
            return ApplicationData.Current.LocalFolder.Path;
        }
        catch (InvalidOperationException)
        {
            string directory = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "HeliosLauncher");
            Directory.CreateDirectory(directory);
            return directory;
        }
    }
}
