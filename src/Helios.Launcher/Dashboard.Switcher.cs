using System.Numerics;
using System.Security.Principal;
using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Windows.Graphics;
using WinRT.Interop;

namespace Helios_Launcher;

/// <summary>
/// Productivity in Xbox mode: the Apps shelf (T3 Code, editors, terminals, browsers) and the app switcher ring.
/// In Xbox mode Alt+Tab opens the ring; anywhere, a double press of the Xbox button does, and a single press over a
/// desktop app does too (games keep the overlay). The ring lists the same windows as Alt+Tab, Helios included, so
/// it is also the way home from an app.
/// </summary>
public sealed partial class Dashboard
{
    private SwitcherWindow? _switcher;
    private AltTabHook? _altTab;
    private EventWaitHandle? _gamingSwitcherClaim;
    private long _switcherSession;
    private bool _altTabEnabled = true;
    private bool _updatingSwitcherSetting;
    private long _deactivatedAt;

    private void InitializeSwitcher()
    {
        _altTab = new AltTabHook(DispatcherQueue);
        _altTab.KeyPressed += AltTabKeyPressed;
        _window.Closed += (_, _) =>
        {
            _altTab.Dispose();
            _gamingSwitcherClaim?.Dispose();
            _gamingSwitcherClaim = null;
            _switcher?.Shutdown();
        };
        RenderSwitcherSetting();
        UpdateAppsHint();
        // Hidden scrollbars: the mouse wheel scrolls a shelf sideways, eased.
        foreach (var shelf in new[] { ShelfScroll, AppsScroll, FavoritesScroll })
            shelf.AddHandler(PointerWheelChangedEvent, new Microsoft.UI.Xaml.Input.PointerEventHandler(ShelfWheel), true);
    }

    // The per-session marker gives Gaming priority over the separate GPUI process. Its lifetime follows this
    // window, including a crash, and it also blocks the Desktop picker when the Gaming picker is turned off.
    private void ClaimGamingSwitcher()
    {
        if (_gamingSwitcherClaim is not null)
            return;
        try
        {
            using var user = WindowsIdentity.GetCurrent();
            if (user.User is { } sid)
                _gamingSwitcherClaim = new EventWaitHandle(false, EventResetMode.ManualReset,
                    $@"Local\HeliosGamingSwitcher-{sid.Value}");
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException
            or WaitHandleCannotBeOpenedException or ArgumentException)
        {
            // Another process can own the name as a different kernel object (WaitHandleCannotBeOpenedException);
            // reserving it is best effort and must never take the launcher down.
            System.Diagnostics.Debug.WriteLine($"Could not reserve Gaming Alt+Tab: {error.Message}");
        }
    }

    private void ReleaseGamingSwitcher()
    {
        _gamingSwitcherClaim?.Dispose();
        _gamingSwitcherClaim = null;
    }

    private void ShelfWheel(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs args)
    {
        if (sender is not Microsoft.UI.Xaml.Controls.ScrollViewer shelf || shelf.ScrollableWidth <= 0
            || shelf.HorizontalScrollMode == Microsoft.UI.Xaml.Controls.ScrollMode.Disabled)
            return;
        int delta = args.GetCurrentPoint(shelf).Properties.MouseWheelDelta;
        shelf.ChangeView(Math.Clamp(shelf.HorizontalOffset - delta * 1.6, 0, shelf.ScrollableWidth), null, null, !AnimationsEnabled);
        args.Handled = true;
    }

    /// <summary>
    /// The keyboard hook runs while the PC is awake and something needs it: Alt+Tab in Xbox mode with the setting on,
    /// or the tiling shortcuts while tiling is on.
    /// </summary>
    private void UpdateAltTabHook()
    {
        ApplyTiling(); // Starts or stops tiling for the current mode, then syncs the hook.
        SyncKeyboardHook();
    }

    private void AltTabKeyPressed(SwitcherKey key, long session)
    {
        if (key is SwitcherKey.Open or SwitcherKey.OpenBackward)
        {
            _switcherSession = session;
            bool backward = key == SwitcherKey.OpenBackward;
            if (_switcher?.IsOpen == true)
            {
                if (backward)
                    _switcher.Previous();
                else
                    _switcher.Next();
            }
            else if (OpenSwitcher(controller: false, backward: backward))
                AltTabHook.SuppressAltMenu();
            else
            {
                _switcherSession = 0;
                _altTab?.ReleaseToWindows(session); // Nothing to show: let Windows handle this Alt+Tab.
            }
            return;
        }
        if (session != _switcherSession || _switcher?.IsOpen != true)
            return;
        switch (key)
        {
            case SwitcherKey.Next: _switcher.Next(); break;
            case SwitcherKey.Previous: _switcher.Previous(); break;
            case SwitcherKey.Commit: _switcher.Commit(); break;
            case SwitcherKey.Cancel: _switcher.Cancel(); break;
            case SwitcherKey.CloseSelected: _switcher.CloseSelected(); break;
        }
    }

    /// <summary>
    /// Opens the switcher: compact near the mouse cursor in Ring mode (or centered on the active monitor for
    /// controller/inspection), and full-monitor in Frames mode. <paramref name="returnTo"/> is the window a cancel
    /// goes back to; by default whatever has the foreground.
    /// </summary>
    private bool OpenSwitcher(bool controller, bool backward = false, nint returnTo = 0)
    {
        if (_switcher?.IsOpen == true || _closed || IntroShowing)
            return _switcher?.IsOpen == true;
        _switcher ??= CreateSwitcher();
        var front = Helios_Launcher.Windows.Foreground.Read();
        var exclude = new HashSet<nint> { _switcher.Handle };
        if (_overlay is not null)
            exclude.Add(WindowNative.GetWindowHandle(_overlay));
        var windows = TaskWindows.List(exclude);
        if (windows.Count == 0)
            return false;
        nint back = returnTo != 0 ? returnTo : front.Handle == _switcher.Handle ? _switcher.ReturnTo : front.Handle;
        int selected = backward ? windows.Count - 1 : SwitcherPolicy.InitialSelection(windows.Count, windows[0].Handle == back);

        // The ring is Helios in use: leave efficiency mode first, or its first frames would be throttled.
        _backgroundDelay.Stop();
        if (ProcessMode.IsBackground)
            ProcessMode.SetBackground(false);

        var style = _preferences.Switcher;
        var frontMonitor = front.Monitor.Width > 0 ? front.Monitor : DisplayArea.Primary.OuterBounds;
        var frontWork = front.WorkArea.Width > 0 ? front.WorkArea : (front.Monitor.Width > 0 ? front.Monitor : DisplayArea.Primary.WorkArea);
        double frontScale = front.Scale > 0 ? front.Scale : 1.0;

        RectInt32 targetMonitor = frontMonitor;
        RectInt32 clampBounds = front.CoversMonitor ? frontMonitor : frontWork;
        double targetScale = frontScale;
        PixelPoint? cursor = null;

        if (style == SwitcherStyle.Ring && !controller && !Inspection.Enabled)
        {
            var pointer = Helios_Launcher.Windows.Foreground.ReadPointerTarget();
            targetMonitor = pointer.Monitor.Width > 0 ? pointer.Monitor : frontMonitor;
            var targetWork = pointer.WorkArea.Width > 0 ? pointer.WorkArea : (pointer.Monitor.Width > 0 ? pointer.Monitor : frontWork);
            bool coversTarget = front.CoversMonitor && targetMonitor == frontMonitor;
            clampBounds = coversTarget ? targetMonitor : targetWork;
            targetScale = pointer.Scale;
            cursor = pointer.Cursor;
        }

        SetInputSource(controller);
        _switcher.Open(windows, selected, back, WindowNative.GetWindowHandle(_window), targetMonitor, clampBounds,
            targetScale, cursor, controller, AccentColor(), style);
        UpdateControllerPolling();
        return true;
    }

    private SwitcherWindow CreateSwitcher()
    {
        var switcher = new SwitcherWindow(_graphics) { ActivateWindow = ActivateFromSwitcher };
        switcher.BlackLevel.Enabled = _preferences.HdrBlackLevel;
        switcher.SelectionChanged += () =>
        {
            if (_controllerInput)
                _controller.Tick();
        };
        switcher.Dismissing += () =>
        {
            _altTab?.DismissSession(_switcherSession);
            _switcherSession = 0;
        };
        switcher.Hidden += () =>
        {
            UpdateControllerPolling();
            if (!_windowActive && _overlay?.IsOpen != true)
                _backgroundDelay.Start();
        };
        return switcher;
    }

    /// <summary>Helios's own window comes back through the main window, which restores full screen in Xbox mode.</summary>
    private bool ActivateFromSwitcher(TaskWindow window)
    {
        if (window.Handle != WindowNative.GetWindowHandle(_window))
            return false;
        _window.BringForward();
        return true;
    }

    /// <summary>A double press of the Xbox button. Over the overlay, the ring replaces it and cancels back to the game.</summary>
    private void SwitcherRequested(bool controller)
    {
        nint returnTo = 0;
        if (_overlay?.IsOpen == true)
        {
            returnTo = _overlayTarget;
            _overlay.Dismiss(animate: false);
        }
        OpenSwitcher(controller, returnTo: returnTo);
    }

    /// <summary>Coming back to Helios (from an app, a game or the switcher): the shell settles into place.</summary>
    private void AnimateReturn()
    {
        if (!AnimationsEnabled || IntroShowing || LaunchShowing)
            return;
        // ShellContent carries the intro's XAML RenderTransform, which rules out composition scale on it; the body
        // and header have none.
        Body.CenterPoint = new Vector3((float)Body.ActualWidth / 2, (float)Math.Min(Body.ActualHeight, _size.Height) / 2, 0);
        Motion.Enter(Body, new Vector3(0, 14, 0), 480, fromOpacity: .3f, fromScale: .975f);
        Motion.Enter(Header, new Vector3(0, -8, 0), 380, fromOpacity: .5f);
    }

    // ---- Apps shelf ----

    private const double AppTileWidth = 148, AppTileHeight = 108;

    private TileStyle AppTileStyle => new(AppTileWidth, AppTileHeight, TileMetrics.CornerRadius(_theme.Corners), TileShape.Landscape);

    /// <summary>The desktop's icons, and the Apps shelf that the console home (Games first) shows below its games.</summary>
    private void ShowApps()
    {
        ShowDesktop();
        var apps = _shellHome ? WorkspaceApps() : LibraryViews.Apps(_games);
        var style = AppTileStyle;
        bool inWorkspace = ShellWorkHome && ActiveWorkspace is not null;
        AppsHint.Text = inWorkspace && apps.Count == 0
            ? "None of this workspace's apps are installed. Right-click an app in Games → Apps to add it."
            : AppsHintText();
        // A pinned project with no apps of its own is fully represented by the Projects card on Work.
        bool projectOnly = ShellWorkHome && ActiveWorkspace is { ProjectRoot: not null } && apps.Count == 0;
        var visibility = Visible(!DesktopHome && !ShellPlayHome && !projectOnly && (apps.Count > 0 || inWorkspace));
        if (AppsRow.Visibility != visibility)
        {
            AppsRow.Visibility = visibility;
            ApplyLayoutMetrics(); // The hero gives up room so Home still fits the screen.
        }
        if (AppsShelf.ItemsSource is Tile[] shown && shown.Length == apps.Count
            && shown.Zip(apps).All(pair => pair.First.Game == pair.Second && pair.First.Style == style))
            return; // Unchanged: keep realized tiles and their focus.
        AppsShelf.ItemsSource = apps.Select(app => new Tile(app, style)).ToArray();
    }

    private void UpdateAppsHint() => AppsHint.Text = AppsHintText();

    private string AppsHintText() => InHeliosMode
        ? (_altTabEnabled ? "Alt+Tab or double-press the Xbox button to switch" : "Double-press the Xbox button to switch")
        : "Double-press the Xbox button to switch apps";

    private void ManageAppsClicked(object sender, RoutedEventArgs args)
    {
        ShowAllGames();
        SetFilter(LibraryFilter.Apps);
        Navigate(Screen.Library);
    }

    private void OpenSwitcherClicked(object sender, RoutedEventArgs args) => OpenSwitcher(controller: _controllerInput);

    // ---- Settings ----

    private void LoadSwitcherSetting(IReadOnlyDictionary<string, string> settings)
    {
        _altTabEnabled = settings.GetValueOrDefault(SwitcherPolicy.SettingKey) != "false";
        RenderSwitcherSetting();
        UpdateControllerPolling();
        UpdateAppsHint();
    }

    private void RenderSwitcherSetting()
    {
        _updatingSwitcherSetting = true;
        SwitcherToggle.IsOn = _altTabEnabled;
        _updatingSwitcherSetting = false;
        SwitcherMessage.Text = SwitcherPolicy.Describe(_altTabEnabled);
    }

    private async void SwitcherChanged(object sender, RoutedEventArgs args)
    {
        if (_updatingSwitcherSetting)
            return;
        _altTabEnabled = SwitcherToggle.IsOn;
        RenderSwitcherSetting();
        UpdateAltTabHook();
        UpdateAppsHint();
        if (_store is { } store)
            await SaveSettingAsync(store, SwitcherPolicy.SettingKey, _altTabEnabled ? "true" : "false", "app switcher setting");
    }
}
