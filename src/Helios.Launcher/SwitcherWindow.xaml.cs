using System.Diagnostics;
using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics;
using Windows.UI.ViewManagement;
using VirtualKey = Windows.System.VirtualKey;
using WinRT.Interop;

namespace Helios_Launcher;

/// <summary>
/// The app switcher: a ring of the open apps' icons over a dimmed screen, with a live preview of the selected
/// window in the middle. Alt+Tab opens it in Xbox mode (the keyboard hook drives it while Alt is held), a double
/// press of the Xbox button opens it with a controller, and the mouse can point, scroll and click. Choosing an app
/// brings it forward at once and the ring dissolves over it in parallel; the window itself is transparent. The look
/// is Ink Glass (<see cref="InkGlass"/>): the ring and the frames animate, never the DWM preview or the real windows.
/// The preview frame shows the app's icon at once and fades the live preview in only once the frame stands still.
/// </summary>
public sealed partial class SwitcherWindow : Window
{
    private const double FramesCaptionSpace = 128;
    private const double RingCommitExitMs = 130;
    private const double RingCancelExitMs = 115;
    private const double FramesCommitExitMs = 190;
    private const double FramesCancelExitMs = 150;
    private readonly nint _handle;
    private readonly GraphicsEngine _graphics;
    private readonly AppRing _ring;
    private readonly WindowFrames _frames;
    private ISwitcherView _view;
    private SwitcherStyle _style = SwitcherStyle.Ring;
    private bool _compactRing = true;
    private RingWindowMetrics _ringLayout;
    private RectInt32 _targetMonitor;
    private RectInt32 _clampBounds;
    private PixelPoint? _cursor;
    private double _appliedScale = 1;
    private XamlRoot? _trackedXamlRoot;
    private FrameMetrics _frameMetrics;
    private readonly DispatcherQueueTimer _previewRamp;

    /// <summary>One timer, restarted by every step: the live preview waits for the plate and the selection.</summary>
    private readonly DispatcherQueueTimer _previewSettle;
    private readonly LivePreviewGate _previewGate = new();
    private readonly Stopwatch _previewClock = Stopwatch.StartNew();
    private readonly AccessibilitySettings _accessibility = new();
    private readonly UISettings _uiSettings = new();
    private global::Windows.UI.Color _surfaceAccent;
    private bool _observingContrast;

    // Ink Glass brushes for the caption pill, preview frame and scrim: reused when the material changes.
    private readonly SolidColorBrush _captionFill = new();
    private readonly SolidColorBrush _previewFill = new();
    private readonly SolidColorBrush _titleBrush = new();
    private readonly SolidColorBrush _secondaryBrush = new();
    private readonly SolidColorBrush _scrimBrush = new();
    private readonly GradientStop _edgeLit = new() { Offset = 0 };
    private readonly GradientStop _edgeBody = new() { Offset = .45 };
    private readonly GradientStop _edgeFade = new() { Offset = 1 };
    private readonly LinearGradientBrush _edgeBrush;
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
    private global::Windows.Foundation.Point? _lastPointer;
    private global::Windows.Foundation.Point? _turnAnchor;
    private DispatcherQueueTimer? _dwell;
    private int _dwellIndex = -1;

    /// <summary>Resting on an icon this long turns the ring to it.</summary>
    private const double DwellMs = 360;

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
        _previewSettle = DispatcherQueue.CreateTimer();
        _previewSettle.IsRepeating = false;
        _previewSettle.Tick += (_, _) => RevealLivePreview();
        // The edge reflex: lit from the upper left (InkGlass.LightAngleDegrees), fading along the edge.
        _edgeBrush = new LinearGradientBrush
        {
            StartPoint = new global::Windows.Foundation.Point(0, 0),
            EndPoint = new global::Windows.Foundation.Point(1, 1),
            GradientStops = { _edgeLit, _edgeBody, _edgeFade },
        };
        CaptionBacking.Background = _captionFill;
        CaptionBacking.BorderBrush = _edgeBrush;
        PreviewFrame.Background = _previewFill;
        PreviewFrame.BorderBrush = _edgeBrush;
        WindowTitle.Foreground = _titleBrush;
        AppName.Foreground = _secondaryBrush;
        PreviewHint.Foreground = _secondaryBrush;
        CompactHints.Foreground = _secondaryBrush;
        Scrim.Fill = _scrimBrush;

        try
        {
            _accessibility.HighContrastChanged += ContrastSettingsChanged;
            _observingContrast = true;
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidCastException)
        {
            Debug.WriteLine(error);
        }
    }

    private void ContrastSettingsChanged(AccessibilitySettings sender, object args) => DispatcherQueue.TryEnqueue(() =>
    {
        if (IsOpen)
            ApplySurface(_surfaceAccent);
    });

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

    /// <summary>
    /// Opens the switcher with the given windows (most recently used first). Ring mode floats compactly near
    /// <paramref name="cursor"/> clamped within <paramref name="clampBounds"/> (or centered when driven by a
    /// controller or headless inspection); Frames mode fills <paramref name="monitor"/>.
    /// </summary>
    internal void Open(IReadOnlyList<TaskWindow> windows, int selected, nint returnTo, nint heliosWindow,
        RectInt32 monitor, RectInt32 clampBounds, double monitorScale, PixelPoint? cursor, bool controller,
        global::Windows.UI.Color accent, SwitcherStyle style = SwitcherStyle.Ring)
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
        _compactRing = style == SwitcherStyle.Ring;
        // Ring mode floats compactly without dimming the whole desktop; Frames mode keeps the full-monitor scrim.
        Scrim.Visibility = _compactRing ? Visibility.Collapsed : Visibility.Visible;
        PreviewFrame.Visibility = _compactRing ? Visibility.Visible : Visibility.Collapsed;
        _frames.LivePreviews = _graphics.Profile.LivePreview && !Inspection.Enabled;
        _windows = [.. windows];
        _returnTo = returnTo;
        _heliosWindow = heliosWindow;
        _controller = controller;
        _closing = false;
        _activated = false;
        _touchStart = null;
        _lastPointer = null;
        _turnAnchor = null;
        StopDwell();
        DisposePreview();
        PreviewIcon.Source = null;
        _view.Clear();

        ApplyCaptionChrome();

        double initialScale = monitorScale > 0 ? monitorScale : 1.0;
        var effectiveClamp = clampBounds.Width > 0 && clampBounds.Height > 0 ? clampBounds : monitor;
        _targetMonitor = monitor;
        _clampBounds = effectiveClamp;
        _cursor = cursor;
        _appliedScale = initialScale;
        if (_compactRing)
        {
            _ringLayout = MeasureCompactWindow(initialScale);
            PlaceCompactWindow(initialScale);
        }
        else
        {
            AppWindow.MoveAndResize(Inspection.Enabled ? Inspection.OffScreen(monitor) : monitor);
        }
        _surfaceAccent = accent;
        ApplySurface(accent);

        // Keep Root free of Scale/Translation facades (HdrBlackLevel attaches a handout visual to Root in HDR).
        Root.Opacity = 1;
        Motion.SnapOpacity(ContentLayer, 1);
        Motion.SnapOpacity(PreviewFrame, 1);
        Motion.SnapOpacity(CaptionBacking, 1);
        Motion.SnapOpacity(Scrim, 1);
        Motion.SnapOpacity(Vignette, 1);
        CaptionBacking.Translation = Vector3.Zero;

        // Establish the overlay's Z order independently of whether Windows grants keyboard focus. The compact ring
        // has no layer fade: its glass is on screen from the first frame (AppRing.AnimateOpen).
        if (!_compactRing)
        {
            Motion.Enter(ContentLayer, Vector3.Zero, 140);
            Motion.Enter(Scrim, Vector3.Zero, 190, fromOpacity: .35f);
            Motion.Enter(Vignette, Vector3.Zero, 240);
        }
        AppWindow.Show(false);
        if (!Inspection.Enabled)
            AppWindow.MoveInZOrderAtTop();

        // Measure the window as XAML sees it now that it is on its monitor; track XamlRoot.Changed for live DPI shifts.
        Root.UpdateLayout();
        EnsureXamlRootTracked();
        double scale = _compactRing && monitorScale > 0 && !Inspection.Enabled
            ? initialScale
            : (Root.XamlRoot?.RasterizationScale is > 0 and var rasterization ? rasterization : initialScale);
        _appliedScale = scale;
        if (_compactRing && monitorScale <= 0 && Math.Abs(scale - initialScale) > 0.01)
        {
            _ringLayout = MeasureCompactWindow(scale);
            PlaceCompactWindow(scale);
            Root.UpdateLayout();
        }
        double width = _compactRing
            ? _ringLayout.WindowWidth
            : (Root.ActualWidth > 0 ? Root.ActualWidth : AppWindow.ClientSize.Width / scale);
        double height = _compactRing
            ? _ringLayout.WindowHeight
            : (Root.ActualHeight > 0 ? Root.ActualHeight : AppWindow.ClientSize.Height / scale);
        Layout(width, height);
        // Measure first: the icons are built at the size this screen needs.
        MeasureView();
        _view.Populate(_windows, selected, scale);
        RenderHints();
        // In compact Ring mode CaptionBacking owns the single initial reveal; avoid double-sliding Caption inside it.
        UpdateCaption(0, animate: !_compactRing);
        if (_compactRing && FitCompactCaption(scale))
        {
            ApplyCompactLayout(scale);
            Root.UpdateLayout();
        }
        _view.AnimateOpen();
        if (_compactRing)
        {
            // The preview frame grows with the plate; the caption follows a beat behind, without a delay.
            Motion.Enter(PreviewFrame, Vector3.Zero, SwitcherMotion.PlateGrowMs, fromOpacity: SwitcherMotion.FirstFrameOpacity,
                fromScale: SwitcherMotion.PlateFromScale, useWorkDesktopClamp: false);
            _previewGate.BeginOpening(_previewClock.Elapsed.TotalMilliseconds + PreviewDelayMs(opening: true));
            Motion.Enter(CaptionBacking, new Vector3(0, 4, 0), 110, fromOpacity: .35f, useWorkDesktopClamp: false);
        }
        _open = true;
        if (!Inspection.Enabled)
        {
            Activate();
            if (!_activated)
                Foreground.Take(_handle);
        }
        // The thumbnail is in window coordinates: it waits for the frame to finish growing.
        ShowPreview(opening: true);
        if (Inspection.Enabled)
            RecordInspection();
    }

    /// <summary>
    /// Resolves the current Ink Glass material (the desktop palette, the accent, the graphics profile and any
    /// contrast theme) and recolors the view and the switcher's own brushes. Nothing is allocated.
    /// </summary>
    private void ApplySurface(global::Windows.UI.Color accent)
    {
        var profile = _graphics.Profile;
        var surface = InkGlass.Switcher(DesktopPalette.Current, accent.ToGlass(), profile.Glass, profile.RingGlow,
            profile.Shadows != ShadowMode.Off, ReadContrast());
        _view.ApplySurface(surface);
        _captionFill.Color = surface.CaptionFill.ToWin();
        _previewFill.Color = surface.FrameFill.ToWin();
        _titleBrush.Color = surface.Text.ToWin();
        _secondaryBrush.Color = surface.TextSecondary.ToWin();
        _scrimBrush.Color = surface.Scrim.ToWin();
        _edgeLit.Color = surface.CaptionEdgeLit.ToWin();
        _edgeBody.Color = surface.CaptionEdge.ToWin();
        _edgeFade.Color = surface.CaptionEdge.ToWin();
        // A solid surface (Transparency effects off, a contrast theme) needs no vignette over its scrim.
        Vignette.Visibility = _compactRing || surface.Opaque ? Visibility.Collapsed : Visibility.Visible;
    }

    /// <summary>The contrast theme's system colors while one is on, else null.</summary>
    private ContrastColors? ReadContrast()
    {
        try
        {
            if (!_accessibility.HighContrast)
                return null;
            GlassColor Read(UIElementType type) => _uiSettings.UIElementColor(type).ToGlass();
            return new ContrastColors(Read(UIElementType.Window), Read(UIElementType.WindowText),
                Read(UIElementType.Highlight), Read(UIElementType.HighlightText), Read(UIElementType.GrayText));
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidCastException)
        {
            // The custom brushes and composition visuals need system colors explicitly.
            Debug.WriteLine(error);
            GlassColor ReadResource(string key) => ((SolidColorBrush)Root.Resources[key]).Color.ToGlass();
            return new ContrastColors(ReadResource("SwitcherSystemWindow"), ReadResource("SwitcherSystemText"),
                ReadResource("SwitcherSystemHighlight"), ReadResource("SwitcherSystemHighlightText"),
                ReadResource("SwitcherSystemGrayText"));
        }
    }

    private void EnsureXamlRootTracked()
    {
        var xamlRoot = Root.XamlRoot;
        if (xamlRoot is null || ReferenceEquals(xamlRoot, _trackedXamlRoot))
            return;
        if (_trackedXamlRoot is not null)
            _trackedXamlRoot.Changed -= XamlRootChanged;
        _trackedXamlRoot = xamlRoot;
        xamlRoot.Changed += XamlRootChanged;
    }

    private void XamlRootChanged(XamlRoot sender, XamlRootChangedEventArgs args)
    {
        if (!IsOpen || !_compactRing || Inspection.Enabled)
            return;
        double scale = sender.RasterizationScale;
        if (scale <= 0 || Math.Abs(scale - _appliedScale) <= 0.01)
            return;
        _appliedScale = scale;
        _ringLayout = MeasureCompactWindow(scale);
        FitCompactCaption(scale);
        ApplyCompactLayout(scale);
    }

    private void ApplyCompactLayout(double scale)
    {
        PlaceCompactWindow(scale);
        Layout(_ringLayout.WindowWidth, _ringLayout.WindowHeight);
        MeasureView();
        if (_preview is not null)
            PlacePreview();
    }

    private static PixelRect ToPixelRect(RectInt32 rect) => new(rect.X, rect.Y, rect.Width, rect.Height);

    private void PlaceCompactWindow(double scale)
    {
        var placed = SwitcherPlacement.PlaceNearCursor(_cursor, ToPixelRect(_clampBounds), scale,
            _ringLayout, centerInBounds: _controller || Inspection.Enabled);
        var rect = new RectInt32(placed.X, placed.Y, placed.Width, placed.Height);
        AppWindow.MoveAndResize(Inspection.Enabled ? Inspection.OffScreen(rect) : rect);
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
        if (_observingContrast)
        {
            _accessibility.HighContrastChanged -= ContrastSettingsChanged;
            _observingContrast = false;
        }
        if (_trackedXamlRoot is not null)
        {
            _trackedXamlRoot.Changed -= XamlRootChanged;
            _trackedXamlRoot = null;
        }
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
            Motion.SnapOpacity(ContentLayer, 1);
            Motion.SnapOpacity(PreviewFrame, 1);
            Motion.SnapOpacity(CaptionBacking, 1);
            CaptionBacking.Translation = Vector3.Zero;
            Motion.SnapOpacity(Scrim, 1);
            Motion.SnapOpacity(Vignette, 1);
            Hidden?.Invoke();
        }
        if (motion)
        {
            double exitMs = _compactRing
                ? (cancelled ? RingCancelExitMs : RingCommitExitMs)
                : (cancelled ? FramesCancelExitMs : FramesCommitExitMs);
            if (_compactRing)
            {
                // Fade caption and preview slightly ahead of the shell so nothing orphan-lingers past the wheel.
                Motion.Fade(PreviewFrame, 0, cancelled ? 85 : 95, useWorkDesktopClamp: false);
                Motion.Fade(CaptionBacking, 0, cancelled ? 90 : 100, useWorkDesktopClamp: false);
                Motion.Exit(ContentLayer, Vector3.Zero, exitMs, Done, useWorkDesktopClamp: false);
            }
            else
            {
                Motion.Fade(Scrim, 0, exitMs);
                Motion.Fade(Vignette, 0, exitMs);
                Motion.Exit(ContentLayer, Vector3.Zero, exitMs, Done);
            }
        }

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
        if (ActivateWindow?.Invoke(target) == true || TaskWindows.Activate(target.Handle))
            return;
        // The chosen window closed while the switcher was open: go back where the switch started rather than leave
        // the foreground on the fading switcher.
        if (!TaskWindows.IsShowing(target.Handle) && target.Handle != _returnTo && _activated && !Inspection.Enabled)
            Foreground.Give(_returnTo);
    }

    // ---- Layout ----

    private void RootResized(object sender, SizeChangedEventArgs args)
    {
        if (!IsOpen || args.NewSize.Width <= 0)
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
            _ring.Measure(_center, _metrics, (float)_ringLayout.PlateRadius);
    }

    private void Layout(double width, double height)
    {
        if (_compactRing)
        {
            _metrics = _ringLayout.Ring;
            double availableWheelHeight = Math.Max(140, height - _ringLayout.CaptionHeight);
            bool exact = Math.Abs(width - _ringLayout.WindowWidth) <= 2 && Math.Abs(height - _ringLayout.WindowHeight) <= 2;
            _center = exact
                ? new Vector2((float)_ringLayout.WheelCenterX, (float)_ringLayout.WheelCenterY)
                : new Vector2((float)width / 2, (float)Math.Min(_ringLayout.WheelCenterY, availableWheelHeight / 2));
            _stage = new Vector2((float)width, (float)availableWheelHeight);

            PreviewFrame.Width = _metrics.PreviewWidth;
            PreviewFrame.Height = _metrics.PreviewHeight;
            PreviewFrame.CenterPoint = new Vector3(_metrics.PreviewWidth / 2, _metrics.PreviewHeight / 2, 0);
            PreviewFrame.Margin = new Thickness(_center.X - _metrics.PreviewWidth / 2, _center.Y - _metrics.PreviewHeight / 2, 0, 0);
            double iconSide = Math.Clamp(_metrics.PreviewHeight * 0.56, 36, 72);
            PreviewIcon.Width = iconSide;
            PreviewIcon.Height = iconSide;

            double captionTop = Math.Min(_ringLayout.CaptionTop, Math.Max(0, height - _ringLayout.CaptionHeight));
            CaptionBacking.VerticalAlignment = VerticalAlignment.Top;
            CaptionBacking.Margin = new Thickness(16, captionTop, 16, 0);
            SetCompactCaptionWidth(width);
            return;
        }

        double stageHeight = Math.Max(240, height - FramesCaptionSpace);
        _stage = new Vector2((float)width, (float)stageHeight);
        _frameMetrics = FrameStripLayout.Measure(width, stageHeight, Math.Max(1, _windows.Count));
        _metrics = RingLayout.Measure(width, stageHeight, Math.Max(1, _windows.Count));
        _center = new Vector2((float)width / 2, (float)stageHeight / 2 + 12);
        PreviewFrame.Width = _metrics.PreviewWidth;
        PreviewFrame.Height = _metrics.PreviewHeight;
        PreviewFrame.CenterPoint = new Vector3(_metrics.PreviewWidth / 2, _metrics.PreviewHeight / 2, 0);
        PreviewFrame.Margin = new Thickness(_center.X - _metrics.PreviewWidth / 2, _center.Y - _metrics.PreviewHeight / 2, 0, 0);
        CaptionBacking.VerticalAlignment = VerticalAlignment.Bottom;
        CaptionBacking.Margin = new Thickness(24, 0, 24, 26);
        var margin = CaptionBacking.Margin;
        var padding = CaptionBacking.Padding;
        WindowTitle.MaxWidth = Math.Max(200, width - margin.Left - margin.Right - padding.Left - padding.Right);
    }

    private void SetCompactCaptionWidth(double width)
    {
        var margin = CaptionBacking.Margin;
        var padding = CaptionBacking.Padding;
        var border = CaptionBacking.BorderThickness;
        double available = width - margin.Left - margin.Right - padding.Left - padding.Right - border.Left - border.Right;
        WindowTitle.MaxWidth = CompactHints.MaxWidth = Math.Max(0, available);
    }

    private RingWindowMetrics MeasureCompactWindow(double scale, double captionHeight = 0)
        => RingLayout.WindowLayout(_windows.Count, _targetMonitor.Width / scale, _clampBounds.Height / scale, captionHeight);

    private bool FitCompactCaption(double scale)
    {
        var initial = _ringLayout;
        double measuredHeight = 0;
        double width;
        do
        {
            // A smaller wheel can narrow the window and wrap the hints again. Recheck at the fitted width.
            width = _ringLayout.WindowWidth;
            SetCompactCaptionWidth(width);
            Caption.Measure(new global::Windows.Foundation.Size(CompactHints.MaxWidth, double.PositiveInfinity));
            var padding = CaptionBacking.Padding;
            var border = CaptionBacking.BorderThickness;
            measuredHeight = Math.Max(measuredHeight,
                Math.Ceiling(Caption.DesiredSize.Height + padding.Top + padding.Bottom + border.Top + border.Bottom));
            _ringLayout = MeasureCompactWindow(scale, measuredHeight);
        }
        while (_ringLayout.WindowWidth < width);

        return _ringLayout != initial;
    }

    private void ApplyCaptionChrome()
    {
        if (_compactRing)
        {
            CaptionBacking.Padding = new Thickness(14, 6, 14, 6);
            CaptionBacking.CornerRadius = new CornerRadius(12);
            Caption.Spacing = 2;
            AppName.FontSize = 11;
            AppName.CharacterSpacing = 100;
            WindowTitle.FontSize = 15;
            WindowTitle.FontWeight = Microsoft.UI.Text.FontWeights.SemiBold;
            Hints.Visibility = Visibility.Collapsed;
            PreviewHint.FontSize = 11;
            PreviewHint.Margin = new Thickness(0, 0, 0, 6);
        }
        else
        {
            CaptionBacking.Padding = new Thickness(16, 8, 16, 8);
            CaptionBacking.CornerRadius = new CornerRadius(14);
            Caption.Spacing = 4;
            AppName.FontSize = 13;
            AppName.CharacterSpacing = 160;
            WindowTitle.FontSize = 26;
            WindowTitle.FontWeight = Microsoft.UI.Text.FontWeights.Bold;
            Hints.Visibility = Visibility.Visible;
            CompactHints.Visibility = Visibility.Collapsed;
            PreviewHint.FontSize = 13;
            PreviewHint.Margin = new Thickness(0, 0, 0, 14);
        }
    }

    // ---- Caption and preview ----

    private void UpdateCaption(int direction, bool animate = true)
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
        if (animate && Motion.Enabled)
        {
            if (_compactRing)
                Motion.Enter(Caption, new Vector3(direction * 8, direction == 0 ? 5 : 0, 0), 125, fromOpacity: .35f, useWorkDesktopClamp: false);
            else
                Motion.Enter(Caption, new Vector3(direction * 10, direction == 0 ? 8 : 0, 0), 195, fromOpacity: .35f);
        }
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
    /// Shows the selected app in the preview frame: its icon at once, then its live preview in the frame's final
    /// rectangle once the frame has stopped moving and the selection has settled. Steps during the wait restart
    /// the selection delay, so rapid Tab presses never create a DWM thumbnail per step. Minimized and closed windows, and
    /// the Performance level, keep the icon.
    /// </summary>
    private void ShowPreview(bool opening = false)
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
        int focused = _view.Focused;
        var selected = _windows[focused];
        // The ring's icon has usually decoded already; never leave the previous app's icon showing meanwhile.
        Motion.SnapOpacity(PreviewIcon, .9);
        PreviewIcon.Source = _ring.IconAt(focused);
        _ = ShowPreviewIconAsync(selected, _generation);

        double settleMs = opening ? 0 : PreviewDelayMs(opening: false);
        _previewGate.Arm(_generation, focused, _previewClock.Elapsed.TotalMilliseconds + settleMs);
        RevealLivePreview();
    }

    private static double PreviewDelayMs(bool opening) =>
        Motion.Enabled ? Motion.Ms(SwitcherMotion.LiveRevealDelayMs(opening, motion: true)).TotalMilliseconds : 0;

    /// <summary>The frame stands still: the live preview appears, if it is still for this opening and selection.</summary>
    private void RevealLivePreview()
    {
        _previewSettle.Stop();
        if (!IsOpen || _windows.Count == 0 || !_previewGate.Armed)
            return;
        double delay = Motion.Enabled ? _previewGate.RemainingDelayMs(_previewClock.Elapsed.TotalMilliseconds) : 0;
        if (delay > 0)
        {
            _previewSettle.Interval = TimeSpan.FromMilliseconds(Math.Max(1, delay));
            _previewSettle.Start();
            return;
        }
        if (_previewGate.TryFire(_generation, _view.Focused))
            ShowRingThumbnail(_windows[_view.Focused]);
    }

    private void ShowRingThumbnail(TaskWindow selected)
    {
        // Inspection renders off-screen without DWM; the live preview is DWM-only. The icon is the complete fallback.
        if (!SwitcherMotion.ShowsLivePreview(_graphics.Profile.LivePreview, selected.Minimized,
                TaskWindows.IsShowing(selected.Handle), Inspection.Enabled))
            return;
        _preview = DwmThumbnail.Create(_handle, selected.Handle);
        if (_preview is null)
            return;
        // Start slightly visible and fade icon out cleanly so switching previews never dips to black.
        _previewOpacity = Motion.Enabled ? 48 : 255;
        PlacePreview();
        Motion.Fade(PreviewIcon, 0, 65, useWorkDesktopClamp: false);
        if (Motion.Enabled)
            _previewRamp.Start();
    }

    private void PlacePreview()
    {
        if (_preview is null)
            return;
        double scale = Root.XamlRoot?.RasterizationScale is > 0 and var r ? r : _appliedScale;
        int inset = _compactRing ? Math.Max(2, (int)Math.Round(3 * scale)) : 6;
        var bounds = new RectInt32(
            (int)Math.Round((_center.X - _metrics.PreviewWidth / 2) * scale) + inset,
            (int)Math.Round((_center.Y - _metrics.PreviewHeight / 2) * scale) + inset,
            Math.Max(1, (int)Math.Round(_metrics.PreviewWidth * scale) - inset * 2),
            Math.Max(1, (int)Math.Round(_metrics.PreviewHeight * scale) - inset * 2));
        _preview.Show(bounds, (byte)_previewOpacity);
    }

    private void RampPreview()
    {
        if (_preview is null)
        {
            _previewRamp.Stop();
            return;
        }
        _previewOpacity = Math.Min(255, _previewOpacity + 64);
        _preview.SetOpacity((byte)_previewOpacity);
        if (_previewOpacity >= 255)
            _previewRamp.Stop();
    }

    /// <summary>The icon at the preview frame's size. Stale loads (an earlier opening or selection) are dropped.</summary>
    private async Task ShowPreviewIconAsync(TaskWindow window, int generation)
    {
        var icon = await ShellIcons.GetAsync(window.IconSource, 96);
        if (icon is null || generation != _generation || !IsOpen || _windows.Count == 0
            || _windows[_view.Focused].Handle != window.Handle)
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
        _previewSettle.Stop();
        _previewGate.Cancel();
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
        if (_compactRing)
        {
            var offset = Vector2.Abs(position - _center);
            if (offset.X <= _metrics.PreviewWidth / 2 && offset.Y <= _metrics.PreviewHeight / 2)
            {
                // The preview commits the focused app even where an enlarged icon hit box overlaps it.
                Commit();
                return;
            }
        }

        int index = _view.ItemAt(position, forClick: true);
        if (index >= 0)
        {
            Finish(animate: true, activate: _windows[index], chosen: index);
            return;
        }

        if (_compactRing)
        {
            if (_ring.IsInsidePlate(position))
                return; // Inside the wheel glass plate between icons: stay open.
            if (CaptionBacking.ActualWidth > 0 && CaptionBacking.ActualHeight > 0)
            {
                var captionOrigin = CaptionBacking.TransformToVisual(Root).TransformPoint(default);
                if (point.X >= captionOrigin.X && point.X <= captionOrigin.X + CaptionBacking.ActualWidth
                    && point.Y >= captionOrigin.Y && point.Y <= captionOrigin.Y + CaptionBacking.ActualHeight)
                {
                    Commit();
                    return;
                }
            }
            Cancel();
            return;
        }

        Cancel();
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

    private void RenderHints()
    {
        if (_compactRing)
        {
            bool showCompact = _controller;
            CompactHints.Text = showCompact ? "A Switch  ·  X Close  ·  B Back" : string.Empty;
            CompactHints.Visibility = showCompact ? Visibility.Visible : Visibility.Collapsed;
            if (showCompact && IsOpen && FitCompactCaption(_appliedScale))
                ApplyCompactLayout(_appliedScale);
            return;
        }
        InputHints.Render(Hints,
        (InputHints.Hint[])[
            InputHints.Of("Switch", "Enter", "A"),
            InputHints.Of("Move", "← →", "◀ ▶"),
            InputHints.Of("Close app", "Del", "X"),
            InputHints.Of("Cancel", "Esc", "B"),
        ], _controller);
    }
}
