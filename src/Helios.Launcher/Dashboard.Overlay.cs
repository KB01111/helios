using System.Diagnostics;
using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;
using WinRT.Interop;

namespace Helios_Launcher;

/// <summary>
/// The in-game overlay and the input model around it. The Xbox button (or Ctrl+Shift+H) over a running game opens
/// the Helios overlay, except over Steam games, where Steam's own overlay already answers the same button and
/// Shift+Tab. Over Helios itself the Xbox button goes Home. Hints follow the device in use, keyboard and mouse first.
/// </summary>
public sealed partial class Dashboard
{
    private sealed record GameSession(GameEntry Game, DateTimeOffset Started, long LaunchTick, bool HasManualProcess);

    private OverlayWindow? _overlay;
    private ShellHooks? _hooks;
    private DispatcherQueueTimer? _foregroundCheck;
    private DispatcherQueueTimer? _gameCheck;
    private GameSession? _session;
    private ManualGameProcess? _manualSession;
    private Process? _sessionProcess;
    private uint? _sessionPid;
    private nint _overlayTarget;
    private bool _overlayEnabled = true;
    private bool _updatingOverlaySetting;

    private void InitializeOverlay()
    {
        try
        {
            _hooks = new ShellHooks(WindowNative.GetWindowHandle(_window));
            _hooks.ForegroundChanged += ForegroundChanged;
            _hooks.HotKeyPressed += () => OverlayRequested(controller: false);
        }
        catch (Exception error) when (error is DllNotFoundException or EntryPointNotFoundException or System.ComponentModel.Win32Exception)
        {
            _hooks = null; // The controller path still works without the hotkey.
        }
        // Games often switch to full screen a moment after they take the foreground, so look again periodically.
        _foregroundCheck = DispatcherQueue.CreateTimer();
        _foregroundCheck.Interval = TimeSpan.FromSeconds(1.5);
        _foregroundCheck.Tick += (_, _) =>
        {
            if (_gameCheck?.IsRunning != true)
                ForegroundChanged();
        };
        // Observe the game even while Helios is in front or the overlay is disabled.
        _gameCheck = DispatcherQueue.CreateTimer();
        _gameCheck.Interval = _foregroundCheck.Interval;
        _gameCheck.Tick += (_, _) =>
        {
            ForegroundChanged();
            if (_session is null && _hdrForGame.Length == 0 && !_launching)
                _gameCheck.Stop();
        };
        Root.AddHandler(PointerMovedEvent, new PointerEventHandler(RootPointerMoved), true);
        _window.Closed += (_, _) =>
        {
            _foregroundCheck.Stop();
            _hooks?.Dispose();
            _overlay?.Shutdown();
            _gameCheck.Stop();
            EndSession();
            // The queue runs off the UI thread, so close can finish pending work and retry before exit.
            QueueHdrWork(RestoreGameHdr).GetAwaiter().GetResult();
        };
        RenderOverlaySetting();
    }

    /// <summary>
    /// Full input while Helios or its overlay is in front (and no Home menu dialog is open); just the Xbox button,
    /// polled slowly, while a game is; nothing while the PC sleeps or the controller is turned off in Settings.
    /// </summary>
    private void UpdateControllerPolling()
    {
        // In Xbox mode the Xbox button also opens the app switcher, so it is read in the background even with the
        // overlay turned off.
        bool listenInBackground = _overlayEnabled || XboxMode.IsActive() == true;
        var mode = _suspended || !_controllerEnabled ? ControllerMode.Off
            : _overlay?.IsOpen == true || _switcher?.IsOpen == true ? ControllerMode.Full
            : _windowActive ? (_homeMenu is null ? ControllerMode.Full : ControllerMode.Off)
            : listenInBackground ? ControllerMode.GuideOnly
            : ControllerMode.Off;
        _controller.SetMode(mode);
        UpdateAltTabHook();
        if (!_windowActive && _overlayEnabled && !_suspended)
            _foregroundCheck?.Start();
        else
            _foregroundCheck?.Stop();
        if (_windowActive)
            _hooks?.SetHotKey(false);
    }

    // ---- Foreground tracking ----

    private (ForegroundWindow Window, OverlayRoute Route) ReadForeground() =>
        RouteForeground(Helios_Launcher.Windows.Foreground.Read());

    private (ForegroundWindow Window, OverlayRoute Route) RouteForeground(ForegroundWindow window)
    {
        bool helios = window.ProcessId == (uint)Environment.ProcessId;
        bool session = _session is not null && _sessionPid == window.ProcessId && window.ProcessId != 0;
        // Xbox mode shows apps full screen, so a maximized editor must not pass for a borderless game.
        bool knownApp = !session && (ProductivityApps.IsKnownProcess(window.ProcessPath) || IsLibraryApp(window.ProcessPath));
        var route = OverlayPolicy.Route(new ForegroundApp(helios, window.ProcessPath, window.CoversMonitor, session,
            session ? _session!.Game.Source : null, knownApp), XboxMode.IsActive() == true);
        return (window, route);
    }

    private void ForegroundChanged()
    {
        if (_closed)
            return;
        var previousSession = _session;
        uint? previousSessionPid = _sessionPid;
        var window = Helios_Launcher.Windows.Foreground.Read();
        if (_manualSession is { } manual)
        {
            if (manual.Update(window.ProcessId, out uint pid))
            {
                if (_sessionPid != pid)
                    FloatGameProcess(pid);
                _sessionPid = pid;
            }
            else
                EndSession();
        }
        else if (_session is { } current)
        {
            if (_sessionProcess is { } process && HasExited(process)
                || _sessionProcess is null && Environment.TickCount64 - current.LaunchTick > 180_000)
                EndSession();
            else if (_sessionProcess is null && window.ProcessId != 0)
                TryBindForeground(current, window);
        }
        CheckGameHdr();

        var (_, route) = RouteForeground(window);
        PauseTilingFor(route);
        // The hotkey is only taken while a non-Steam game is in front, so desktop apps keep Ctrl+Shift+H.
        _hooks?.SetHotKey(_overlayEnabled && route == OverlayRoute.Game);
        ClassifyForeground(route);
        if (_windowActive && ShellPlayHome && _screen == Screen.Home
            && (!ReferenceEquals(previousSession, _session) || previousSessionPid != _sessionPid))
            _ = RefreshPlayHeroAsync();
    }

    private void TryBindForeground(GameSession current, ForegroundWindow window)
    {
        var since = TimeSpan.FromMilliseconds(Environment.TickCount64 - current.LaunchTick);
        if (!OverlayPolicy.CanBeSession(current.Game.Source, window.ProcessPath, window.ProcessId == (uint)Environment.ProcessId, since))
            return;
        try
        {
            var process = Process.GetProcessById((int)window.ProcessId);
            if (current.Game.Source == GameSource.Manual)
                _manualSession = new ManualGameProcess(process);
            else
                _sessionProcess = process;
            _sessionPid = window.ProcessId;
            FloatGameProcess(window.ProcessId); // Its window may have been tiled before the game was recognized.
        }
        catch (Exception error) when (error is ArgumentException or InvalidOperationException)
        {
            // The window disappeared before it could be bound.
        }
    }

    /// <summary>True when a process is one of the apps on the Apps shelf (an executable added by hand, say).</summary>
    private bool IsLibraryApp(string? processPath) =>
        processPath is not null && _games.Any(game => game.IsApp && string.Equals(game.Target, processPath, StringComparison.OrdinalIgnoreCase));

    private static bool HasExited(Process process)
    {
        try
        {
            return process.HasExited;
        }
        catch (Exception error) when (error is InvalidOperationException or System.ComponentModel.Win32Exception)
        {
            return true;
        }
    }

    private void StartSession(GameEntry game, Process? manualProcess)
    {
        EndSession();
        _session = new GameSession(game, DateTimeOffset.UtcNow, Environment.TickCount64, manualProcess is not null);
        if (manualProcess is not null)
            _manualSession = new ManualGameProcess(manualProcess);
        _gameCheck?.Start();
        ForegroundChanged();
    }

    private void EndSession()
    {
        _session = null;
        _manualSession?.Dispose();
        _manualSession = null;
        _sessionPid = null;
        _sessionProcess?.Dispose();
        _sessionProcess = null;
    }

    // ---- Opening the overlay ----

    private void GuidePressed()
    {
        if (_windowActive)
        {
            GoHome();
            return;
        }
        OverlayRequested(controller: true);
    }

    private void OverlayRequested(bool controller)
    {
        if (_overlay?.IsOpen == true || _switcher?.IsOpen == true)
            return;
        var (window, route) = ReadForeground();
        switch (route)
        {
            case OverlayRoute.Game when _overlayEnabled:
                OpenOverlay(window, controller);
                break;
            case OverlayRoute.App when controller:
                // A desktop app in Xbox mode: the switcher, which also leads back to Helios.
                OpenSwitcher(controller: true);
                break;
            case OverlayRoute.Helios when controller && !_picking:
                GoHome();
                break;
            // Steam: the Steam overlay answers the Xbox button and Shift+Tab itself.
            // None: the desktop or a windowed app; Game Bar handles the Xbox button there.
        }
    }

    private void OpenOverlay(ForegroundWindow window, bool controller)
    {
        _overlay ??= CreateOverlay();
        _overlayTarget = window.Handle;
        bool session = _session is not null && _sessionPid == window.ProcessId;
        var game = session
            ? new OverlayGame(_session!.Game.Title, Tile.SourceLabel(_session.Game.Source), _session.Game.Artwork, _session.Started, CanQuit: true)
            : new OverlayGame(string.IsNullOrWhiteSpace(window.Title) ? "Your game" : window.Title, "Now playing", null, null, CanQuit: true);
        var monitor = window.Monitor.Width > 0 ? window.Monitor : DisplayArea.Primary.OuterBounds;
        // The overlay is Helios in use: leave efficiency mode while it is open.
        _backgroundDelay.Stop();
        if (ProcessMode.IsBackground)
            ProcessMode.SetBackground(false);
        SetInputSource(controller);
        _overlay.Open(game, monitor, window.Scale, controller, AccentColor());
        UpdateControllerPolling();
    }

    private OverlayWindow CreateOverlay()
    {
        var overlay = new OverlayWindow(_menuSounds);
        overlay.BlackLevel.Enabled = _preferences.HdrBlackLevel;
        overlay.Command += OverlayCommandInvoked;
        overlay.Hidden += () =>
        {
            UpdateControllerPolling();
            if (!_windowActive)
                _backgroundDelay.Start();
        };
        return overlay;
    }

    private void OverlayCommandInvoked(OverlayCommand command)
    {
        switch (command)
        {
            case OverlayCommand.Resume:
                Helios_Launcher.Windows.Foreground.Give(_overlayTarget);
                break;
            case OverlayCommand.SwitchApps:
                OpenSwitcher(_controllerInput, returnTo: _overlayTarget);
                break;
            case OverlayCommand.Home:
                ShowFromOverlay(Screen.Home);
                break;
            case OverlayCommand.Library:
                ShowFromOverlay(Screen.Library);
                break;
            case OverlayCommand.QuitGame:
                // Give the game the foreground so any "save before quitting?" prompt can be answered.
                Helios_Launcher.Windows.Foreground.Give(_overlayTarget);
                Status.Text = Helios_Launcher.Windows.Foreground.RequestClose(_overlayTarget)
                    ? "Asked the game to close"
                    : "The game window is already gone";
                break;
            case OverlayCommand.Sleep:
                RunPower(PowerAction.Sleep, "Going to sleep…");
                break;
            case OverlayCommand.Restart:
                RunPower(PowerAction.Restart, "Restarting…");
                break;
            case OverlayCommand.ShutDown:
                RunPower(PowerAction.ShutDown, "Shutting down…");
                break;
        }
    }

    private void ShowFromOverlay(Screen screen)
    {
        _window.BringForward();
        ClosePowerMenu();
        HideLaunch(animate: false);
        KeyboardPane.Visibility = Visibility.Collapsed;
        if (screen == Screen.Library)
            ShowAllGames();
        Navigate(screen);
    }

    private void GoHome()
    {
        if (IntroShowing)
        {
            FinishIntro();
            return;
        }
        ClosePowerMenu();
        HideLaunch(animate: true);
        KeyboardPane.Visibility = Visibility.Collapsed;
        if (_screen != Screen.Home)
            Navigate(Screen.Home);
        else
            RestoreFocus();
    }

    // ---- Input device ----

    private void RootPointerMoved(object sender, PointerRoutedEventArgs args)
    {
        if (_controllerInput && args.Pointer.PointerDeviceType != Microsoft.UI.Input.PointerDeviceType.Touch)
            SetInputSource(false);
    }

    // ---- Settings ----

    private void LoadOverlaySetting(IReadOnlyDictionary<string, string> settings)
    {
        _overlayEnabled = settings.GetValueOrDefault(OverlayPolicy.SettingKey) != "false";
        RenderOverlaySetting();
        UpdateControllerPolling();
    }

    private void RenderOverlaySetting()
    {
        _updatingOverlaySetting = true;
        OverlayToggle.IsOn = _overlayEnabled;
        _updatingOverlaySetting = false;
        OverlayMessage.Text = $"While a game is in front, press the Xbox button or {ShellHooks.HotKeyLabel} to open Helios over it: "
            + "resume, go Home, open the library, quit the game, or sleep. Steam games keep Steam's own overlay "
            + "(the Xbox button or Shift+Tab). If Game Bar opens too, turn off Open Game Bar using this button on a controller in Game Bar settings.";
    }

    private async void OverlayChanged(object sender, RoutedEventArgs args)
    {
        if (_updatingOverlaySetting)
            return;
        PlayMenuSound(MenuCue.Confirm);
        _overlayEnabled = OverlayToggle.IsOn;
        if (!_overlayEnabled)
            _hooks?.SetHotKey(false);
        UpdateControllerPolling();
        if (_store is { } store)
            await SaveSettingAsync(store, OverlayPolicy.SettingKey, _overlayEnabled ? "true" : "false", "overlay setting");
    }

    private void OpenGameBarClicked(object sender, RoutedEventArgs args) => OpenSystemSurface("ms-settings:gaming-gamebar", "Game Bar settings");
}
