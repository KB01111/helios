using System.Diagnostics;
using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics;
using VirtualKey = Windows.System.VirtualKey;
using WinRT.Interop;

namespace Helios_Launcher;

/// <summary>
/// The app switcher: a ring of the open apps' icons over a dimmed screen, with a live preview of the selected
/// window in the middle. Alt+Tab opens it in Xbox mode (the keyboard hook drives it while Alt is held), a double
/// press of the Xbox button opens it with a controller, and the mouse can point, scroll and click. Choosing an app
/// zooms through its icon while the app comes forward underneath; the window itself is transparent, so the ring
/// dissolves straight into it.
/// </summary>
public sealed partial class SwitcherWindow : Window
{
    private const double CaptionSpace = 128;
    private const double PreviewEnterMs = 200;
    private readonly nint _handle;
    private readonly GraphicsEngine _graphics;
    private readonly AppRing _ring;
    private readonly WindowFrames _frames;
    private ISwitcherView _view;
    private SwitcherStyle _style = SwitcherStyle.Ring;
    private FrameMetrics _frameMetrics;
    private readonly DispatcherQueueTimer _previewRamp;
    private readonly Dictionary<string, string> _appNames = new(StringComparer.OrdinalIgnoreCase);
    private List<TaskWindow> _windows = [];
    private nint _returnTo;
    private nint _heliosWindow;
    private DwmThumbnail? _preview;
    private RingMetrics _metrics;
    private Vector2 _center;
    private int _previewOpacity;
    private int _generation;
    private bool _open, _closing, _activated, _controller, _allowClose;
    private bool _ringPreviewReady;
    private global::Windows.Foundation.Point? _lastPointer;
    private global::Windows.Foundation.Point? _turnAnchor;
    private DispatcherQueueTimer? _dwell;
    private int _dwellIndex = -1;

    /// <summary>Resting on an icon this long turns the ring to it.</summary>
    private const double DwellMs = 420;

    /// <summary>After a pointer turn, the pointer must travel this far before it can highlight or turn again.</summary>
    private const double TurnRearmDistance = 36;

    internal SwitcherWindow(GraphicsEngine graphics)
    {
        InitializeComponent();
        BlackLevel = HdrBlackLevel.ForSeeThroughWindow(Root, HdrHider, HdrHost, Motion.Compositor, AppWindow.Id);
        _graphics = graphics;
        _handle = WindowNative.GetWindowHandle(this);
        var presenter = OverlappedPresenter.Create();
        presenter.SetBorderAndTitleBar(false, false);
        presenter.IsAlwaysOnTop = true;
        presenter.IsResizable = false;
        presenter.IsMaximizable = false;
        presenter.IsMinimizable = false;
        AppWindow.SetPresenter(presenter);
        AppWindow.IsShownInSwitchers = false; // The switcher never lists itself, here or in Windows.
        AppWindow.SetIcon("Assets/AppIcon.ico");
        Foreground.SquareCorners(_handle);
        try
        {
            SystemBackdrop = new TransparentBackdrop();
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or DllNotFoundException or EntryPointNotFoundException)
        {
            // Without a see-through window, the switcher still works over a solid dimmed background.
            Root.Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(global::Windows.UI.Color.FromArgb(0xF2, 5, 9, 20));
        }
        _ring = new AppRing(graphics, DecorHost, Icons);
        _frames = new WindowFrames(graphics, DecorHost, Icons, _handle);
        _view = _ring;
        AppWindow.Closing += (_, args) =>
        {
            if (_allowClose)
                return;
            args.Cancel = true; // Alt+F4 here cancels the switch instead of closing anything.
            Cancel();
        };
        Activated += (_, args) =>
        {
            if (args.WindowActivationState != WindowActivationState.Deactivated)
            {
                _activated = true;
                return;
            }
            // Something else took the foreground (the Start menu, a notification): step aside without switching.
            if (_open && _activated && !_closing)
                Finish(animate: false, activate: null);
        };
        _previewRamp = DispatcherQueue.CreateTimer();
        _previewRamp.Interval = TimeSpan.FromMilliseconds(16);
        _previewRamp.Tick += (_, _) => RampPreview();
    }

    internal nint Handle => _handle;
    internal nint ReturnTo => _returnTo;

    /// <summary>Keeps the switcher's dark tones deep while its display is in HDR.</summary>
    internal HdrBlackLevel BlackLevel { get; }

    internal bool IsOpen => _open && !_closing;

    /// <summary>Brings the chosen window forward. The dashboard handles Helios's own window (it may need full screen).</summary>
    internal Func<TaskWindow, bool>? ActivateWindow { get; set; }

    /// <summary>Input stops as soon as dismissal starts, even while the exit animation is visible.</summary>
    internal event Action? Dismissing;

    /// <summary>The switcher finished hiding.</summary>
    internal event Action? Hidden;

    /// <summary>Opens over <paramref name="monitor"/> with the given windows, most recently used first.</summary>
    internal void Open(IReadOnlyList<TaskWindow> windows, int selected, nint returnTo, nint heliosWindow, RectInt32 monitor,
        double monitorScale, bool controller, global::Windows.UI.Color accent, SwitcherStyle style = SwitcherStyle.Ring)
    {
        _generation++;
        _open = false;
        if (style != _style)
        {
            _view.Clear();
            _style = style;
            _view = style == SwitcherStyle.Frames ? _frames : _ring;
            _view.Attach();
        }
        // The ring has one preview in its middle; frames carry their own.
        PreviewFrame.Visibility = style == SwitcherStyle.Ring ? Visibility.Visible : Visibility.Collapsed;
        _frames.LivePreviews = _graphics.Profile.LivePreview && !Inspection.Enabled;
        _windows = [.. windows];
        _returnTo = returnTo;
        _heliosWindow = heliosWindow;
        _controller = controller;
        _closing = false;
        _activated = false;
        _ringPreviewReady = !Motion.Enabled;
        _touchStart = null;
        _lastPointer = null;
        _turnAnchor = null;
        StopDwell();
        DisposePreview();
        PreviewIcon.Source = null;
        _view.Clear();
        AppWindow.MoveAndResize(Inspection.Enabled ? Inspection.OffScreen(monitor) : monitor);
        _view.SetAccent(accent);

        // Establish the overlay's Z order independently of whether Windows grants keyboard focus.
        Motion.Enter(Root, Vector3.Zero, 140);
        Motion.Enter(Scrim, Vector3.Zero, 190, fromOpacity: .35f);
        Motion.Enter(Vignette, Vector3.Zero, 240);
        AppWindow.Show(false);
        if (!Inspection.Enabled)
            AppWindow.MoveInZOrderAtTop();

        // Measure the window as XAML sees it now that it is on its monitor: the DPI there decides the layout.
        Root.UpdateLayout();
        double scale = Root.XamlRoot?.RasterizationScale is > 0 and var rasterization ? rasterization : monitorScale;
        double width = Root.ActualWidth > 0 ? Root.ActualWidth : AppWindow.ClientSize.Width / scale;
        double height = Root.ActualHeight > 0 ? Root.ActualHeight : AppWindow.ClientSize.Height / scale;
        Layout(width, height);
        // Measure first: the icons are built at the size this screen needs.
        MeasureView();
        _view.Populate(_windows, selected, scale);
        _view.AnimateOpen();
        if (style == SwitcherStyle.Ring)
            Motion.Enter(PreviewFrame, Vector3.Zero, PreviewEnterMs, fromScale: .97f);
        RenderHints();
        UpdateCaption(0);
        _open = true;
        if (!Inspection.Enabled)
        {
            Activate();
            if (!_activated)
                Foreground.Take(_handle);
        }
        ShowPreview();
        if (style == SwitcherStyle.Ring && !_ringPreviewReady)
        {
            int generation = _generation;
            // The thumbnail is in window coordinates. Wait for the XAML preview frame to settle around it.
            Motion.After(Motion.Transition(PreviewEnterMs), () =>
            {
                if (generation != _generation || !IsOpen)
                    return;
                _ringPreviewReady = true;
                ShowRingThumbnail(_windows[_view.Focused]);
            });
        }
        if (Inspection.Enabled)
            RecordInspection();
    }

    /// <summary>
    /// The headless test run: frames through the opening, a turn to the next app, a pointer-style turn and the
    /// cancel, written to the inspection folder. Ends with the ring closed and nothing activated.
    /// </summary>
    private void RecordInspection()
    {
        void At(double ms, Action action) => Motion.After(ms, action);
        void Frame(double ms, string name) => At(ms, () => _ = Inspection.CaptureAsync(Root, name));
        foreach (int ms in new[] { 16, 70, 140, 220, 320, 480, 800 })
            Frame(ms, $"ring-open-{ms:0000}");
        At(900, Next);
        foreach (int ms in new[] { 940, 1000, 1080, 1250 })
            Frame(ms, $"ring-next-{ms:0000}");
        At(1350, () =>
        {
            if (_windows.Count > 3 && _view.TurnTo(RingLayout.Wrap(_view.Selected + 3, _windows.Count)))
            {
                UpdateCaption(0);
                ShowPreview();
            }
        });
        foreach (int ms in new[] { 1400, 1480, 1700 })
            Frame(ms, $"ring-turn-{ms:0000}");
        At(1800, () => Finish(animate: true, activate: null, cancelled: true));
        foreach (int ms in new[] { 1840, 1900 })
            Frame(ms, $"ring-cancel-{ms:0000}");
    }

    // ---- Commands ----

    internal void Next() => Move(1);

    internal void Previous() => Move(-1);

    private void Move(int direction)
    {
        if (!IsOpen || _windows.Count < 2)
            return;
        StopDwell();
        _view.Move(direction);
        UpdateCaption(direction);
        ShowPreview();
        SelectionChanged?.Invoke();
        // The pointer has to move again before it highlights anything.
        _lastPointer = null;
        _turnAnchor = null;
    }

    /// <summary>Raised on every selection change, for a controller tick.</summary>
    internal event Action? SelectionChanged;

    internal void Commit()
    {
        if (!IsOpen)
            return;
        if (_windows.Count == 0)
        {
            Cancel();
            return;
        }
        int chosen = _view.Focused;
        Finish(animate: true, activate: _windows[chosen], chosen: chosen);
    }

    internal void Cancel()
    {
        if (!IsOpen)
            return;
        var original = _windows.FirstOrDefault(window => window.Handle == _returnTo);
        Finish(animate: true, activate: original, cancelled: true);
    }

    /// <summary>Asks the selected app to close. Helios itself stays; it is the home.</summary>
    internal void CloseSelected()
    {
        if (!IsOpen || _windows.Count == 0)
            return;
        int index = _view.Focused;
        var target = _windows[index];
        if (target.Handle == _heliosWindow)
        {
            PreviewHint.Text = "Helios is your home and stays open";
            return;
        }
        if (!TaskWindows.Close(target.Handle))
            return;
        DisposePreview();
        int generation = _generation;
        _view.RemoveAt(index, () =>
        {
            if (generation != _generation || !IsOpen)
                return;
            _windows.Remove(target);
            if (_windows.Count == 0)
            {
                Cancel();
                return;
            }
            UpdateCaption(0);
            ShowPreview();
        });
        // Apps that ask to save first keep their window showing: bring it forward so the question can be answered.
        // Apps that hide to the tray on close are gone from view and stay that way.
        Motion.After(800, () =>
        {
            if (generation == _generation && IsOpen && TaskWindows.IsShowing(target.Handle))
                Finish(animate: true, activate: target);
        });
    }

    internal void HandleController(ControllerAction action)
    {
        if (!_controller)
        {
            _controller = true;
            RenderHints();
        }
        switch (action)
        {
            case ControllerAction.Right or ControllerAction.Down or ControllerAction.NextTab: Next(); break;
            case ControllerAction.Left or ControllerAction.Up or ControllerAction.PreviousTab: Previous(); break;
            case ControllerAction.Confirm: Commit(); break;
            case ControllerAction.Back or ControllerAction.Guide: Cancel(); break;
            case ControllerAction.Search: CloseSelected(); break;
        }
    }

    /// <summary>Closes the window for good when Helios exits.</summary>
    internal void Shutdown()
    {
        _allowClose = true;
        _generation++;
        _open = false;
        StopDwell();
        DisposePreview();
        Close();
    }

    // ---- Opening and closing ----

    private void Finish(bool animate, TaskWindow? activate, bool cancelled = false, int chosen = -1)
    {
        if (!_open || _closing)
            return;
        _closing = true;
        _touchStart = null;
        Root.ReleasePointerCaptures();
        StopDwell();
        int generation = ++_generation;
        Dismissing?.Invoke();
        DisposePreview();
        bool motion = animate && Motion.Enabled;
        if (motion)
        {
            if (cancelled)
                _view.AnimateCancel();
            else
                _view.AnimateCommit(chosen >= 0 ? chosen : _view.Focused);
        }
        void Done()
        {
            if (generation != _generation)
                return;
            _open = false;
            _closing = false;
            AppWindow.Hide();
            _view.Clear();
            PreviewIcon.Source = null;
            Hidden?.Invoke();
        }
        if (motion)
            Motion.Exit(Root, Vector3.Zero, cancelled ? 150 : 190, Done);

        // Transfer focus while the topmost overlay fades. A second Alt+Tab can now start over the new app.
        if (activate is { } target)
            ActivateTarget(target);
        else if (cancelled && _activated && !Inspection.Enabled)
            Foreground.Give(_returnTo);
        if (!motion)
            Done();
    }

    private void ActivateTarget(TaskWindow target)
    {
        if (ActivateWindow?.Invoke(target) != true)
            TaskWindows.Activate(target.Handle);
    }

    // ---- Layout ----

    private void RootResized(object sender, SizeChangedEventArgs args)
    {
        if (!_open || args.NewSize.Width <= 0)
            return;
        Layout(args.NewSize.Width, args.NewSize.Height);
        MeasureView();
        if (_preview is not null || _style == SwitcherStyle.Frames)
            ShowPreview();
    }

    private Vector2 _stage;

    private void MeasureView()
    {
        if (_style == SwitcherStyle.Frames)
            _frames.Measure(_stage, _frameMetrics);
        else
            _ring.Measure(_center, _metrics);
    }

    private void Layout(double width, double height)
    {
        double ringHeight = Math.Max(240, height - CaptionSpace);
        _stage = new Vector2((float)width, (float)ringHeight);
        _frameMetrics = FrameStripLayout.Measure(width, ringHeight, Math.Max(1, _windows.Count));
        _metrics = RingLayout.Measure(width, ringHeight, Math.Max(1, _windows.Count));
        _center = new Vector2((float)width / 2, (float)ringHeight / 2 + 12);
        PreviewFrame.Width = _metrics.PreviewWidth;
        PreviewFrame.Height = _metrics.PreviewHeight;
        PreviewFrame.CenterPoint = new Vector3(_metrics.PreviewWidth / 2, _metrics.PreviewHeight / 2, 0);
        PreviewFrame.Margin = new Thickness(_center.X - _metrics.PreviewWidth / 2, _center.Y - _metrics.PreviewHeight / 2, 0, 0);
        var margin = CaptionBacking.Margin;
        var padding = CaptionBacking.Padding;
        WindowTitle.MaxWidth = Math.Max(200, width - margin.Left - margin.Right - padding.Left - padding.Right);
    }

    // ---- Caption and preview ----

    private void UpdateCaption(int direction)
    {
        if (_windows.Count == 0)
            return;
        var selected = _windows[_view.Focused];
        bool helios = selected.Handle == _heliosWindow;
        WindowTitle.Text = helios ? "Helios Home" : selected.Title;
        AppName.Text = (helios ? "HELIOS" : DescribeApp(selected)).ToUpperInvariant();
        Microsoft.UI.Xaml.Automation.Peers.FrameworkElementAutomationPeer.FromElement(WindowTitle)
            ?.RaiseAutomationEvent(Microsoft.UI.Xaml.Automation.Peers.AutomationEvents.LiveRegionChanged);
        PreviewHint.Text = selected.Minimized ? "Minimized" : string.Empty;
        if (Motion.Enabled)
            Motion.Enter(Caption, new Vector3(direction * 10, direction == 0 ? 8 : 0, 0), 195, fromOpacity: .35f);
    }

    private string DescribeApp(TaskWindow window)
    {
        if (window.ProcessPath is not { } path)
            return "App";
        if (_appNames.TryGetValue(path, out var cached))
            return cached;
        string name;
        try
        {
            var info = FileVersionInfo.GetVersionInfo(path);
            name = !string.IsNullOrWhiteSpace(info.FileDescription) ? info.FileDescription!
                : !string.IsNullOrWhiteSpace(info.ProductName) ? info.ProductName!
                : Path.GetFileNameWithoutExtension(path);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException)
        {
            name = Path.GetFileNameWithoutExtension(path);
        }
        if (_appNames.Count > 64)
            _appNames.Clear();
        return _appNames[path] = name;
    }

    /// <summary>
    /// Shows the selected window's live preview, fitted into the frame. Minimized windows, and the Performance
    /// level, show the app's icon instead.
    /// </summary>
    private void ShowPreview()
    {
        if (!IsOpen)
            return;
        if (_style == SwitcherStyle.Frames)
        {
            // Each frame keeps its own preview; re-placing them is cheap and never flickers.
            _frames.ShowPreviews();
            return;
        }
        DisposePreview();
        if (_windows.Count == 0)
            return;
        var selected = _windows[_view.Focused];
        _ = ShowPreviewIconAsync(selected, _generation);
        if (_ringPreviewReady)
            ShowRingThumbnail(selected);
    }

    private void ShowRingThumbnail(TaskWindow selected)
    {
        // Inspection renders off-screen without DWM; the live preview is DWM-only.
        if (!_graphics.Profile.LivePreview || selected.Minimized || Inspection.Enabled)
            return;
        _preview = DwmThumbnail.Create(_handle, selected.Handle);
        if (_preview is null)
            return;
        Motion.Fade(PreviewIcon, 0, 80);
        _previewOpacity = Motion.Enabled ? 0 : 255;
        PlacePreview();
        if (Motion.Enabled)
            _previewRamp.Start();
    }

    private void PlacePreview()
    {
        if (_preview is null)
            return;
        double scale = Root.XamlRoot?.RasterizationScale ?? 1;
        const int inset = 6;
        var bounds = new RectInt32(
            (int)Math.Round((_center.X - _metrics.PreviewWidth / 2) * scale) + inset,
            (int)Math.Round((_center.Y - _metrics.PreviewHeight / 2) * scale) + inset,
            (int)Math.Round(_metrics.PreviewWidth * scale) - inset * 2,
            (int)Math.Round(_metrics.PreviewHeight * scale) - inset * 2);
        _preview.Show(bounds, (byte)_previewOpacity);
    }

    private void RampPreview()
    {
        if (_preview is null)
        {
            _previewRamp.Stop();
            return;
        }
        _previewOpacity = Math.Min(255, _previewOpacity + 52);
        _preview.SetOpacity((byte)_previewOpacity);
        if (_previewOpacity >= 255)
            _previewRamp.Stop();
    }

    private async Task ShowPreviewIconAsync(TaskWindow window, int generation)
    {
        PreviewIcon.Opacity = _preview is null ? .9 : 0;
        var icon = await ShellIcons.GetAsync(window.IconSource, 96);
        if (icon is null || generation != _generation || _windows[_view.Focused].Handle != window.Handle)
            return;
        var bitmap = new WriteableBitmap(icon.Width, icon.Height);
        using (var stream = System.Runtime.InteropServices.WindowsRuntime.WindowsRuntimeBufferExtensions.AsStream(bitmap.PixelBuffer))
            stream.Write(icon.Bgra);
        bitmap.Invalidate();
        PreviewIcon.Source = bitmap;
    }

    private void DisposePreview()
    {
        _frames.HidePreviews();
        _previewRamp.Stop();
        _preview?.Dispose();
        _preview = null;
    }

    // ---- Input ----

    private void RootKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (args.Key is >= VirtualKey.GamepadA and <= VirtualKey.GamepadRightThumbstickLeft)
        {
            args.Handled = true; // XInput drives the controller.
            return;
        }
        if (_controller)
        {
            _controller = false;
            RenderHints();
        }
        bool shift = Microsoft.UI.Input.InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Shift)
            .HasFlag(global::Windows.UI.Core.CoreVirtualKeyStates.Down);
        switch (args.Key)
        {
            case VirtualKey.Tab: Move(shift ? -1 : 1); break;
            case VirtualKey.Right or VirtualKey.Down: Next(); break;
            case VirtualKey.Left or VirtualKey.Up: Previous(); break;
            case VirtualKey.Enter or VirtualKey.Space: Commit(); break;
            case VirtualKey.Escape: Cancel(); break;
            case VirtualKey.Delete: CloseSelected(); break;
            default: return;
        }
        args.Handled = true;
    }

    private void RootWheel(object sender, PointerRoutedEventArgs args)
    {
        int delta = args.GetCurrentPoint(Root).Properties.MouseWheelDelta;
        if (delta != 0)
            Move(delta > 0 ? -1 : 1);
        args.Handled = true;
    }

    private global::Windows.Foundation.Point? _touchStart;

    /// <summary>A touch travelling this far sideways is a swipe through the apps, not a tap.</summary>
    private const double SwipeDistance = 48;

    /// <summary>A touch that moves less than this before it lifts is a tap.</summary>
    private const double TapSlop = 14;

    private void RootPressed(object sender, PointerRoutedEventArgs args)
    {
        if (!IsOpen)
            return;
        var point = args.GetCurrentPoint(Root).Position;
        if (args.Pointer.PointerDeviceType == Microsoft.UI.Input.PointerDeviceType.Touch)
        {
            // Touch decides on release: a tap switches, a sideways swipe moves through the apps.
            _touchStart = point;
            Root.CapturePointer(args.Pointer);
            args.Handled = true;
            return;
        }
        PressAt(point);
        args.Handled = true;
    }

    private void RootReleased(object sender, PointerRoutedEventArgs args)
    {
        if (_touchStart is not { } start || !IsOpen)
            return;
        _touchStart = null;
        Root.ReleasePointerCapture(args.Pointer);
        var point = args.GetCurrentPoint(Root).Position;
        double dx = point.X - start.X, dy = point.Y - start.Y;
        if (Math.Abs(dx) >= SwipeDistance && Math.Abs(dx) > Math.Abs(dy))
            Move(dx < 0 ? 1 : -1); // Swipe left to bring the next app in, as on a scrolling row.
        else if (Math.Abs(dx) + Math.Abs(dy) <= TapSlop)
            PressAt(start);
        args.Handled = true;
    }

    private void RootTouchCanceled(object sender, PointerRoutedEventArgs args) => _touchStart = null;

    private void PressAt(global::Windows.Foundation.Point point)
    {
        var position = new Vector2((float)point.X, (float)point.Y);
        int index = _view.ItemAt(position);
        if (index >= 0)
        {
            Finish(animate: true, activate: _windows[index], chosen: index);
            return;
        }

        // Only the center preview and the app tiles belong to the ring. Gaps and the dimmed backdrop dismiss it.
        var offset = Vector2.Abs(position - _center);
        if (_style == SwitcherStyle.Frames || offset.X > _metrics.PreviewWidth / 2 || offset.Y > _metrics.PreviewHeight / 2)
        {
            Cancel();
        }
    }

    private void RootPointerMoved(object sender, PointerRoutedEventArgs args)
    {
        if (!IsOpen || args.Pointer.PointerDeviceType == Microsoft.UI.Input.PointerDeviceType.Touch)
            return;
        var point = args.GetCurrentPoint(Root).Position;
        // Ignore the pointer until it actually moves, so wherever it rested does not steal the selection.
        if (_lastPointer is not { } last)
        {
            _lastPointer = point;
            return;
        }
        if (Math.Abs(point.X - last.X) + Math.Abs(point.Y - last.Y) < 4)
            return;
        _lastPointer = point;
        if (_controller)
        {
            _controller = false;
            RenderHints();
        }
        // After a turn, a still pointer sits over whichever icon slid under it. Wait for real movement before it
        // counts again, or the ring would chase the cursor round and round.
        if (_turnAnchor is { } anchor)
        {
            if (Math.Abs(point.X - anchor.X) + Math.Abs(point.Y - anchor.Y) < TurnRearmDistance)
                return;
            _turnAnchor = null;
        }
        int index = _view.ItemAt(new Vector2((float)point.X, (float)point.Y));
        // Leaving an icon keeps the last highlight until another icon is reached, so the caption does not flicker
        // while the pointer crosses the gaps.
        if (index < 0 || index == _view.Focused && (_view.Hovered == index || _view.Hovered < 0))
        {
            if (index < 0)
                StopDwell();
            return;
        }
        _view.SetHover(index);
        UpdateCaption(0);
        ShowPreview();
        StartDwell(index, point);
    }

    // Resting on an icon turns the ring to it, with the same spring and pulse as a button press.
    private void StartDwell(int index, global::Windows.Foundation.Point point)
    {
        if (!Motion.Enabled)
            return;
        _dwellIndex = index;
        if (_dwell is null)
        {
            _dwell = DispatcherQueue.CreateTimer();
            _dwell.Interval = TimeSpan.FromMilliseconds(DwellMs);
            _dwell.IsRepeating = false;
            _dwell.Tick += (_, _) =>
            {
                if (!IsOpen || _dwellIndex < 0 || _view.Hovered != _dwellIndex)
                    return;
                _view.TurnTo(_dwellIndex);
                _turnAnchor = _lastPointer;
                _dwellIndex = -1;
                UpdateCaption(0);
                ShowPreview();
                SelectionChanged?.Invoke();
            };
        }
        _dwell.Stop();
        _dwell.Start();
    }

    private void StopDwell()
    {
        _dwell?.Stop();
        _dwellIndex = -1;
    }

    private void RenderHints() => InputHints.Render(Hints,
    [
        InputHints.Of("Switch", "Enter", "A"),
        InputHints.Of("Move", "← →", "◀ ▶"),
        InputHints.Of("Close app", "Del", "X"),
        InputHints.Of("Cancel", "Esc", "B"),
    ], _controller);
}
