using System.Runtime.InteropServices;
using Helios.Library;
using Microsoft.UI.Dispatching;

namespace Helios_Launcher.Windows;

/// <summary>A tiling shortcut, from the keyboard hook or the command palette.</summary>
internal enum TilingAction
{
    FocusLeft, FocusRight, FocusUp, FocusDown,
    MoveLeft, MoveRight, MoveUp, MoveDown,
    ResizeLeft, ResizeRight, ResizeUp, ResizeDown,
    Fullscreen, Float, Close, Switcher,
}

/// <summary>
/// Snaps app windows into tiles, one <see cref="TilingWorkspace"/> per monitor. It is event driven and costs nothing
/// while nothing changes: WinEvent hooks report windows appearing, closing, minimizing, gaining focus and being
/// dragged (never pointer or caret motion), bursts are coalesced into one arrangement, and each window is moved only
/// when its tile actually changed. Moves are asynchronous and never activate or reorder anything, so a hung app cannot
/// stall Helios and typing focus never jumps. Games, dialogs and Helios itself float (<see cref="TilingPolicy"/>).
/// </summary>
internal sealed partial class WindowTiler : IDisposable
{
    private const uint EventForeground = 0x0003, EventMoveSizeStart = 0x000A, EventMoveSizeEnd = 0x000B,
        EventMinimizeStart = 0x0016, EventMinimizeEnd = 0x0017,
        EventDestroy = 0x8001, EventShow = 0x8002, EventHide = 0x8003, EventCloaked = 0x8017, EventUncloaked = 0x8018;
    private const uint OutOfContextSkipOwnProcess = 0x0002;
    private const int GwlStyle = -16, GwlExStyle = -20;
    private const long WsThickFrame = 0x40000, WsMaximizeBox = 0x10000, WsExTopmost = 0x8;
    private const uint GwOwner = 4, GaRoot = 2, GaRootOwner = 3;
    private const uint SwpNoSize = 0x1, SwpNoMove = 0x2, SwpNoZOrder = 0x4, SwpNoActivate = 0x10, SwpNoOwnerZOrder = 0x200,
        SwpAsync = 0x4000;
    private const int SwShowNoActivate = 4, SwShowMaximized = 3, SwShowMinNoActive = 7;
    private const uint WpfRestoreToMaximized = 2;
    private const int DwmwaExtendedFrameBounds = 9, DwmwaBorderColor = 34;
    private const uint DwmColorDefault = 0xFFFFFFFF;

    private readonly DispatcherQueue _queue;
    private readonly WinEventProc _proc;
    private readonly List<nint> _hooks = [];
    private readonly Dictionary<nint, TilingWorkspace> _workspaces = [];
    private readonly Dictionary<nint, Managed> _managed = [];
    private readonly HashSet<nint> _floating = [];
    private readonly HashSet<nint> _pending = [];
    private readonly HashSet<nint> _dirty = [];
    private readonly Dictionary<nint, uint> _borders = [];

    /// <summary>
    /// Where each window was before Helios first moved it. Kept while a window is out of the layout for a while
    /// (minimized, hidden, floated), dropped when it closes, and put back when tiling stops.
    /// </summary>
    private readonly TilingRestorationJournal<WindowPlacement> _originals = new();
    private nint _dragging;
    private readonly DispatcherQueueTimer _settle;
    private readonly DispatcherQueueTimer _verify;
    private readonly uint _ownProcess = (uint)Environment.ProcessId;
    private bool _active, _paused, _border = true;
    /// <summary>Held while this tiler runs; Helios Desktop's tiler takes the same one, so only one tiles.</summary>
    private Mutex? _session;
    private readonly DispatcherQueueTimer _sessionRetry;
    private TilingLayout _layout = TilingLayout.Dwindle;
    private TilingGaps _gaps = TilingGaps.Small;
    private uint _accent = 0x006BB8FF;

    private sealed class Managed(nint monitor)
    {
        internal nint Monitor { get; set; } = monitor;

        /// <summary>The window rectangle last requested, so unchanged tiles cost nothing on the next arrangement.</summary>
        internal Rect? Applied { get; set; }

        /// <summary>Scrolled out of view (Columns) and moved off every display.</summary>
        internal bool Parked { get; set; }

        /// <summary>Placed with estimated frame borders (it was maximized); placed exactly on the next check.</summary>
        internal bool Refine { get; set; }
    }

    internal WindowTiler(DispatcherQueue queue)
    {
        _queue = queue;
        _proc = WinEventCallback;
        // New windows often show, then resize, retitle or maximize themselves within a few frames: wait for them to
        // settle so each burst costs one arrangement.
        _settle = queue.CreateTimer();
        _settle.Interval = TimeSpan.FromMilliseconds(60);
        _settle.IsRepeating = false;
        _settle.Tick += (_, _) => Settle();
        // Some apps (and Xbox mode) maximize a window right after it appears. One cheap check shortly after each
        // arrangement puts such windows back in their tiles, without listening to every location change system-wide.
        _verify = queue.CreateTimer();
        _verify.Interval = TimeSpan.FromMilliseconds(450);
        _verify.IsRepeating = false;
        _verify.Tick += (_, _) => Verify();
        // While Helios Desktop tiles, look again every few seconds: when it stops, this tiler starts by itself.
        _sessionRetry = queue.CreateTimer();
        _sessionRetry.Interval = TimeSpan.FromSeconds(2);
        _sessionRetry.IsRepeating = true;
        _sessionRetry.Tick += (_, _) => RetrySession();
    }

    private void RetrySession()
    {
        if (_active || !HeldByDesktop)
        {
            _sessionRetry.Stop();
            return;
        }
        if (!TakeSession())
            return;
        _sessionRetry.Stop();
        HeldByDesktop = false;
        _active = true;
        Start();
        SessionTaken?.Invoke();
    }

    /// <summary>
    /// The retry took the session after Helios Desktop let go: the owner syncs what depends on <see cref="IsActive"/>
    /// (the tiling shortcuts, the status line). Raised on the UI thread.
    /// </summary>
    internal event Action? SessionTaken;

    /// <summary>True for the process of a game Helios is tracking; its windows always float.</summary>
    internal Func<uint, bool>? IsGameProcess { get; set; }

    internal bool IsActive => _active;

    /// <summary>
    /// Helios Desktop's tiler holds the session (<see cref="TilingPolicy.SessionMutexName"/>), so this one stays off
    /// and tries again on the next <see cref="Configure"/>.
    /// </summary>
    internal bool HeldByDesktop { get; private set; }

    /// <summary>Windows currently tiled, across every monitor.</summary>
    internal int Count => _managed.Count;

    /// <summary>Turns tiling on or off and applies the layout, gaps and focus border. Cheap when nothing changed.</summary>
    internal void Configure(bool active, TilingLayout layout, TilingGaps gaps, bool border, global::Windows.UI.Color accent)
    {
        uint color = (uint)(accent.R | (accent.G << 8) | (accent.B << 16));
        bool relayout = layout != _layout || gaps != _gaps;
        bool recolor = border != _border || color != _accent;
        _layout = layout;
        _gaps = gaps;
        _border = border;
        _accent = color;
        if (active != _active)
        {
            if (active && !TakeSession())
            {
                HeldByDesktop = true;
                _sessionRetry.Start();
                return;
            }
            HeldByDesktop = false;
            _sessionRetry.Stop();
            _active = active;
            if (active)
            {
                Start();
            }
            else
            {
                Stop();
                ReleaseSession();
            }
            return;
        }
        if (!active)
        {
            HeldByDesktop = false;
            _sessionRetry.Stop();
        }
        if (!_active)
            return;
        if (relayout)
        {
            foreach (var (monitor, workspace) in _workspaces)
            {
                workspace.Layout = layout;
                _dirty.Add(monitor);
            }
            ArrangeDirty();
        }
        else if (recolor)
        {
            UpdateBorders();
        }
    }

    /// <summary>While a game is in front nothing moves; changes are remembered and applied when it leaves.</summary>
    internal void SetPaused(bool paused)
    {
        if (paused == _paused)
            return;
        _paused = paused;
        if (!paused && _active)
            ArrangeDirty();
    }

    /// <summary>Moves the accent border to whatever is in front now.</summary>
    internal void RefreshFocus()
    {
        if (_active)
            UpdateBorders();
    }

    /// <summary>
    /// A process turned out to be the running game (its window may have been tiled before Helios knew): its windows
    /// leave the layout, go back where they were, and float from now on.
    /// </summary>
    internal void ReleaseProcess(uint process)
    {
        if (!_active || process == 0)
            return;
        bool changed = false;
        foreach (nint window in _managed.Keys.ToArray())
        {
            uint thread = GetWindowThreadProcessId(window, out uint owner);
            if (thread == 0 || owner != process)
                continue;
            if (!_originals.MatchesOwner(window, owner, thread))
            {
                changed |= Forget(window, destroyed: true);
                continue;
            }
            Forget(window);
            Restore(window);
            _floating.Add(window);
            changed = true;
        }
        if (changed)
            ArrangeDirty();
    }

    /// <summary>Forgets every placement and tiles the open windows again from scratch.</summary>
    internal void Retile()
    {
        if (!_active)
            return;
        Stop(handBack: false); // Keep where windows came from: they are tiled again straight away.
        _floating.Clear();
        Start();
    }

    /// <summary>
    /// Runs a tiling shortcut on the window in front. <paramref name="target"/> is the window that was in front when the
    /// keys were pressed, including its owner: if the foreground identity has changed, the shortcut is dropped
    /// rather than retargeted. Returns false when there was nothing to act on.
    /// </summary>
    internal bool Handle(TilingAction action, TilingWindowIdentity? target = null)
    {
        if (!_active)
            return false;
        nint front = GetForegroundWindow();
        uint thread = GetWindowThreadProcessId(front, out uint process);
        var identity = new TilingWindowIdentity(front, process, thread);
        if (!identity.IsValid || (target is { } requested && !requested.Matches(identity)))
            return false;
        // A reused HWND belongs to the new foreground owner. Retire only the old bookkeeping,
        // without resetting the replacement's borders or applying its predecessor's placement.
        if (_managed.ContainsKey(front) && !_originals.MatchesOwner(front, process, thread))
        {
            Forget(front, destroyed: true);
            ScheduleSettle();
            if (GetForegroundWindow() != front || !identity.Matches(ObservePlacementOwner(front)))
                return false;
        }
        if (action == TilingAction.Close)
            return process != _ownProcess && Foreground.RequestClose(front);
        if (action == TilingAction.Float)
            return !_paused && ToggleFloating(front); // Nothing moves while a game is in front.
        if (!_managed.TryGetValue(front, out var managed) || !_workspaces.TryGetValue(managed.Monitor, out var workspace))
            return false;
        workspace.Focus(front);
        bool changed;
        switch (action)
        {
            case TilingAction.FocusLeft or TilingAction.FocusRight or TilingAction.FocusUp or TilingAction.FocusDown:
                if (workspace.Neighbor(Direction(action)) is not { } next)
                    return false;
                workspace.Focus(next);
                // Scroll a parked column into view first, so it is on screen as it takes focus.
                Arrange(managed.Monitor);
                if (!OwnsPlacement((nint)next))
                    return false;
                TaskWindows.Activate((nint)next);
                return true;
            case TilingAction.MoveLeft or TilingAction.MoveRight or TilingAction.MoveUp or TilingAction.MoveDown:
                changed = workspace.Swap(Direction(action));
                break;
            case TilingAction.ResizeLeft or TilingAction.ResizeRight or TilingAction.ResizeUp or TilingAction.ResizeDown:
                changed = workspace.Resize(Direction(action));
                break;
            case TilingAction.Fullscreen:
                changed = workspace.ToggleFullscreen();
                break;
            default:
                return false;
        }
        if (changed)
            Arrange(managed.Monitor);
        return changed;
    }

    private static TileDirection Direction(TilingAction action) => ((int)action % 4) switch
    {
        0 => TileDirection.Left,
        1 => TileDirection.Right,
        2 => TileDirection.Up,
        _ => TileDirection.Down,
    };

    public void Dispose()
    {
        _sessionRetry.Stop();
        _active = false;
        Stop();
        ReleaseSession();
    }

    /// <summary>Takes the session's tiling mutex, unless Helios Desktop's tiler has it. Called on the UI thread only.</summary>
    private bool TakeSession()
    {
        if (_session is not null)
            return true;
        var mutex = new Mutex(false, TilingPolicy.SessionMutexName);
        try
        {
            if (!mutex.WaitOne(0))
            {
                mutex.Dispose();
                return false;
            }
        }
        catch (AbandonedMutexException)
        {
            // The last holder died without letting go; the mutex is now ours.
        }
        _session = mutex;
        return true;
    }

    private void ReleaseSession()
    {
        if (_session is not { } mutex)
            return;
        _session = null;
        try
        {
            mutex.ReleaseMutex();
        }
        catch (ApplicationException)
        {
            // Not held by this thread: nothing to release.
        }
        mutex.Dispose();
    }

    // ---- Lifecycle ----

    private void Start()
    {
        foreach (var (first, last) in new[]
                 {
                     (EventForeground, EventForeground), (EventMoveSizeStart, EventMoveSizeEnd),
                     (EventMinimizeStart, EventMinimizeEnd), (EventDestroy, EventHide), (EventCloaked, EventUncloaked),
                 })
        {
            // Out of context: Windows calls back on this (UI) thread through its message loop. Helios's own windows
            // never tile, so their events are skipped at the source.
            nint hook = SetWinEventHook(first, last, 0, _proc, 0, 0, OutOfContextSkipOwnProcess);
            if (hook != 0)
                _hooks.Add(hook);
        }
        Adopt();
    }

    /// <summary>
    /// Unhooks and, unless <paramref name="handBack"/> is false, hands every window back where it was before tiling:
    /// maximized again if it was, and nothing left parked off screen.
    /// </summary>
    private void Stop(bool handBack = true)
    {
        _settle.Stop();
        _verify.Stop();
        foreach (nint hook in _hooks)
            UnhookWinEvent(hook);
        _hooks.Clear();
        foreach (nint window in _managed.Keys)
            SetBorder(window, DwmColorDefault);
        // Put every window back where it was before Helios first moved it, maximized again if it was. The window in
        // front goes last, so it stays in front.
        if (handBack)
        {
            nint front = GetForegroundWindow();
            foreach (nint window in _originals.Windows.OrderBy(window => window == front).ToArray())
                Restore(window);
            _originals.Clear();
        }
        _dragging = 0;
        _managed.Clear();
        _workspaces.Clear();
        _pending.Clear();
        _dirty.Clear();
        _borders.Clear();
    }

    /// <summary>Tiles the windows already open, oldest first, so the one in front ends up focused.</summary>
    private void Adopt()
    {
        var windows = new List<nint>();
        EnumWindows((window, _) =>
        {
            windows.Add(window);
            return true;
        }, 0);
        windows.Reverse(); // EnumWindows lists the front window first.
        foreach (nint window in windows)
            Consider(window);
        nint front = GetForegroundWindow();
        if (_managed.TryGetValue(front, out var managed))
            _workspaces[managed.Monitor].Focus(front);
        ArrangeDirty();
    }

    // ---- Events ----

    private void WinEventCallback(nint hook, uint eventType, nint window, int objectId, int childId, uint thread, uint time)
    {
        if (objectId != 0 || childId != 0 || window == 0 || !_active)
            return;
        switch (eventType)
        {
            case EventDestroy or EventHide or EventCloaked or EventMinimizeStart:
                _pending.Remove(window);
                bool destroyed = eventType == EventDestroy;
                if (destroyed)
                {
                    _floating.Remove(window);
                    _originals.Remove(window);
                    if (_dragging == window)
                        _dragging = 0;
                }
                if (Forget(window, destroyed))
                    ScheduleSettle();
                break;
            case EventShow or EventUncloaked or EventMinimizeEnd:
                if (GetAncestor(window, GaRoot) == window && !_managed.ContainsKey(window))
                {
                    _pending.Add(window);
                    ScheduleSettle();
                }
                break;
            case EventForeground:
                Focused(window);
                break;
            case EventMoveSizeStart:
                _dragging = window; // Held by the pointer: nothing moves it until it is let go.
                break;
            case EventMoveSizeEnd:
                _dragging = 0;
                Dropped(window);
                break;
        }
    }

    private void ScheduleSettle()
    {
        _settle.Stop();
        _settle.Start();
    }

    private void Settle()
    {
        foreach (nint window in _pending)
            Consider(window);
        _pending.Clear();
        ArrangeDirty();
    }

    private void Focused(nint window)
    {
        if (_managed.ContainsKey(window))
        {
            uint thread = GetWindowThreadProcessId(window, out uint process);
            if (thread == 0 || process == 0)
                return;
            if (!_originals.MatchesOwner(window, process, thread))
                Forget(window, destroyed: true); // A later Consider captures the replacement's own original.
        }
        // Full screen ends when focus moves to another window, tiled or floating, on any monitor. Dialogs of the
        // full-screen window itself (a save prompt) leave it alone.
        nint owner = GetAncestor(window, GaRootOwner);
        nint home = _managed.TryGetValue(window, out var own) ? own.Monitor : 0;
        foreach (var (monitor, other) in _workspaces)
        {
            if (monitor != home && other.Fullscreen is { } full && (nint)full != window && (nint)full != owner && other.ExitFullscreen())
                _dirty.Add(monitor);
        }
        if (_dirty.Count > 0)
            ArrangeDirty();

        if (_managed.TryGetValue(window, out var managed))
        {
            var workspace = _workspaces[managed.Monitor];
            bool scrolls = workspace.Layout == TilingLayout.Columns || workspace.Fullscreen is not null;
            if (workspace.Focus(window) && scrolls)
                Arrange(managed.Monitor); // Alt+Tab to a parked column brings it into view.
        }
        else if (!_floating.Contains(window))
        {
            // A second look: some apps only become tileable (a title, a frame) after they first show.
            _pending.Add(window);
            ScheduleSettle();
        }
        UpdateBorders();
    }

    /// <summary>
    /// A window was dragged and let go. Dropped on another tile, the two swap; dropped on another monitor, it moves
    /// there; either way it snaps back into a tile.
    /// </summary>
    private void Dropped(nint window)
    {
        if (!_managed.TryGetValue(window, out var managed) || !OwnsPlacement(window) || !GetCursorPos(out var cursor))
            return;
        managed.Applied = null;
        nint target = MonitorFromPoint(cursor, 2);
        var workspace = _workspaces[managed.Monitor];
        if (target != managed.Monitor && target != 0)
        {
            workspace.Remove(window);
            _dirty.Add(managed.Monitor);
            managed.Monitor = target;
            Workspace(target).Add(window);
        }
        else if (workspace.WindowAt(cursor.X, cursor.Y, except: window) is { } other)
        {
            workspace.Swap(window, other);
        }
        _dirty.Add(managed.Monitor);
        ArrangeDirty();
    }

    // ---- Membership ----

    private void Consider(nint window)
    {
        if (!_active || _managed.ContainsKey(window) || _floating.Contains(window) || !IsWindow(window))
            return;
        uint thread = GetWindowThreadProcessId(window, out uint process);
        if (thread == 0 || process == 0)
            return;
        long style = GetWindowLongPtr(window, GwlStyle).ToInt64();
        long ex = GetWindowLongPtr(window, GwlExStyle).ToInt64();
        var facts = TaskWindows.Describe(window);
        var candidate = new TileCandidate(
            SwitcherPolicy.IsCandidate(facts) && !IsIconic(window),
            (style & WsThickFrame) != 0,
            (style & WsMaximizeBox) != 0,
            GetWindow(window, GwOwner) != 0,
            (ex & WsExTopmost) != 0,
            process == _ownProcess,
            IsGameProcess?.Invoke(process) == true,
            facts.ClassName);
        if (!TilingPolicy.ShouldTile(candidate))
            return;
        nint monitor = MonitorFromWindow(window, 2);
        if (monitor == 0)
            return;
        // Never move a window whose original placement cannot be recovered. An
        // inaccessible or just-created window can be considered again on its next event.
        if (!_originals.TryRememberForAdmission(window, process, thread, () => ReadPlacement(window),
            () => ObservePlacementOwner(window)))
            return;
        _managed[window] = new Managed(monitor);
        Workspace(monitor).Add(window);
        _dirty.Add(monitor);
    }

    private bool Forget(nint window, bool destroyed = false)
    {
        if (!_managed.Remove(window, out var managed))
            return false;
        // A window leaving the layout (minimized, floated, hidden) loses the accent; a closed one needs no call.
        if (!destroyed && _borders.TryGetValue(window, out uint color) && color != DwmColorDefault && OwnsPlacement(window))
        {
            uint reset = DwmColorDefault;
            DwmSetWindowAttribute(window, DwmwaBorderColor, ref reset, sizeof(uint));
        }
        _borders.Remove(window);
        if (destroyed)
        {
            _originals.Remove(window);
            if (_dragging == window)
                _dragging = 0;
        }
        if (_workspaces.TryGetValue(managed.Monitor, out var workspace))
        {
            workspace.Remove(window);
            _dirty.Add(managed.Monitor);
        }
        return true;
    }

    private bool ToggleFloating(nint window)
    {
        if (window == 0)
            return false;
        if (_managed.TryGetValue(window, out var managed))
        {
            if (!OwnsPlacement(window))
                return false;
            Forget(window);
            _floating.Add(window);
            // Float it centered at a comfortable size, above the tiles.
            if (WorkArea(managed.Monitor) is { } area)
                SetWindowPos(window, 0, area.X + area.Width / 6, area.Y + area.Height / 8, area.Width * 2 / 3, area.Height * 3 / 4,
                    SwpNoActivate | SwpNoOwnerZOrder | SwpAsync);
        }
        else
        {
            _floating.Remove(window);
            Consider(window);
        }
        ArrangeDirty();
        return true;
    }

    private TilingWorkspace Workspace(nint monitor)
    {
        if (!_workspaces.TryGetValue(monitor, out var workspace))
            _workspaces[monitor] = workspace = new TilingWorkspace(_layout);
        return workspace;
    }

    // ---- Placement ----

    private void ArrangeDirty()
    {
        if (_paused)
            return;
        DrainDirty();
        UpdateBorders();
        _verify.Stop();
        if (_managed.Count > 0)
            _verify.Start();
    }

    /// <summary>
    /// Arranges every monitor marked dirty. Arranging can mark more (a window that vanished mid-pass, windows moving
    /// off a monitor that is gone). Each pass snapshots/clears the set, with at most four passes per call; the
    /// verification timer retries unresolved monitors later, rather than spinning through a transient display change.
    /// </summary>
    private void DrainDirty()
    {
        for (int pass = 0; pass < 4 && _dirty.Count > 0; pass++)
        {
            var monitors = _dirty.ToArray();
            _dirty.Clear();
            foreach (nint monitor in monitors)
                Arrange(monitor);
        }
    }

    private void Arrange(nint monitor)
    {
        if (_paused || !_workspaces.TryGetValue(monitor, out var workspace))
        {
            _dirty.Add(monitor);
            return;
        }
        _dirty.Remove(monitor);
        if (WorkArea(monitor) is not { } area)
        {
            Rehome(monitor, workspace);
            return;
        }
        double scale = GetDpiForMonitor(monitor, 0, out uint dpi, out _) == 0 && dpi > 0 ? dpi / 96.0 : 1;
        var (inner, outer) = TilingPolicy.Pixels(_gaps, scale);
        var bounds = MonitorBounds(monitor) ?? area;
        foreach (var placement in workspace.Arrange(area, inner, outer))
            Place((nint)placement.Window, placement, area, bounds);
        if (workspace.Fullscreen is { } full && OwnsPlacement((nint)full))
            SetWindowPos((nint)full, 0, 0, 0, 0, 0, SwpNoMove | SwpNoSize | SwpNoActivate | SwpAsync); // To the top.
    }

    private void Place(nint window, TilePlacement placement, TileRect area, TileRect bounds)
    {
        if (!_managed.TryGetValue(window, out var managed))
            return;
        if (!IsWindow(window))
        {
            Forget(window, destroyed: true);
            return;
        }
        uint thread = GetWindowThreadProcessId(window, out uint process);
        if (thread == 0 || process == 0)
            return;
        if (!_originals.MatchesOwner(window, process, thread))
        {
            // Its destroy event was missed (for example during a retile). Do not
            // move an unrelated replacement window using the stale tile.
            Forget(window, destroyed: true);
            return;
        }
        if (window == _dragging)
        {
            managed.Applied = null; // Placed when it is let go.
            return;
        }
        var tile = placement.Rect;
        // A column scrolled partly off its monitor peeks in from the edge, unless another display sits on that side:
        // then it would cover part of that display, so it parks like a column that is fully out of view.
        bool parked = !placement.OnScreen || SpillsOntoAnotherDisplay(tile, bounds);
        if (parked)
        {
            // Park the column beyond every display on its side, at full size, so it keeps rendering (and its live
            // preview in the switcher keeps working) without showing on a neighboring monitor.
            int virtualLeft = GetSystemMetrics(76), virtualWidth = GetSystemMetrics(78);
            int x = tile.X < area.X ? virtualLeft - tile.Width - 64 : virtualLeft + virtualWidth + 64;
            tile = tile with { X = x };
        }
        bool restore = IsZoomed(window) || IsIconic(window);
        if (restore)
            ShowWindowAsync(window, SwShowNoActivate);
        // Windows 11 frames have invisible resize borders outside the visible edge: grow the window by them so the
        // visible edges line up with the tile and the gaps are even.
        GetWindowRect(window, out var current);
        var inset = DwmGetWindowAttribute(window, DwmwaExtendedFrameBounds, out Rect frame, Marshal.SizeOf<Rect>()) == 0 && !restore
            ? new Rect(frame.Left - current.Left, frame.Top - current.Top, current.Right - frame.Right, current.Bottom - frame.Bottom)
            : default; // Unknown until the window is restored: refined on the next check.
        var target = new Rect(tile.X - inset.Left, tile.Y - inset.Top, tile.Right + inset.Right, tile.Bottom + inset.Bottom);
        managed.Parked = parked;
        managed.Refine = restore;
        if (!restore && managed.Applied == target && current == target)
            return;
        managed.Applied = target;
        SetWindowPos(window, 0, target.Left, target.Top, target.Right - target.Left, target.Bottom - target.Top,
            SwpNoZOrder | SwpNoActivate | SwpNoOwnerZOrder | SwpAsync);
    }

    /// <summary>Puts back any window that maximized itself or was moved since its last arrangement.</summary>
    private void Verify()
    {
        if (_paused)
            return;
        List<nint>? stale = null;
        foreach (var (window, managed) in _managed)
        {
            uint thread = GetWindowThreadProcessId(window, out uint process);
            if (!IsWindow(window) || (thread != 0 && process != 0 && !_originals.MatchesOwner(window, process, thread)))
            {
                (stale ??= []).Add(window);
                continue;
            }
            if (thread == 0 || process == 0 || managed.Applied is not { } applied || window == _dragging)
                continue;
            if (managed.Refine || IsZoomed(window) || GetWindowRect(window, out var current) && current != applied)
            {
                managed.Applied = null;
                _dirty.Add(managed.Monitor);
            }
        }
        if (stale is not null)
        {
            foreach (nint window in stale)
            {
                Forget(window, destroyed: true);
                Consider(window); // A live replacement gets its own restore point.
            }
        }
        DrainDirty();
    }

    /// <summary>The focused tile wears the accent on its window border, the others the system default.</summary>
    private void UpdateBorders()
    {
        nint front = GetForegroundWindow();
        foreach (nint window in _managed.Keys)
            SetBorder(window, _border && window == front ? _accent : DwmColorDefault);
    }

    private void SetBorder(nint window, uint color)
    {
        if (_borders.TryGetValue(window, out uint current) ? current == color : color == DwmColorDefault)
            return;
        if (!OwnsPlacement(window))
            return;
        _borders[window] = color;
        DwmSetWindowAttribute(window, DwmwaBorderColor, ref color, sizeof(uint));
    }

    /// <summary>Windows on a monitor that has been disconnected move to the monitor Windows put them on.</summary>
    private void Rehome(nint monitor, TilingWorkspace workspace)
    {
        foreach (long id in workspace.Windows.ToArray())
        {
            nint window = (nint)id;
            if (!_managed.TryGetValue(window, out var managed))
            {
                workspace.Remove(window);
                continue;
            }
            uint thread = GetWindowThreadProcessId(window, out uint process);
            if (!IsWindow(window) || (thread != 0 && process != 0 && !_originals.MatchesOwner(window, process, thread)))
            {
                Forget(window, destroyed: true);
                continue;
            }
            nint target = MonitorFromWindow(window, 2);
            if (thread == 0 || process == 0 || target == 0 || target == monitor)
            {
                // The display topology is still changing. Keep the membership and
                // recovery placement rather than orphaning it under monitor zero.
                _dirty.Add(monitor);
                continue;
            }
            workspace.Remove(window);
            managed.Monitor = target;
            managed.Applied = null;
            Workspace(target).Add(id);
            _dirty.Add(target);
        }
        if (workspace.Count == 0)
        {
            _workspaces.Remove(monitor);
            _dirty.Remove(monitor);
        }
    }

    private static bool SpillsOntoAnotherDisplay(TileRect tile, TileRect bounds)
    {
        if (tile.X < bounds.X && MonitorFromRect(new Rect(tile.X, tile.Y, bounds.X, tile.Bottom), 0) != 0)
            return true;
        return tile.Right > bounds.Right && MonitorFromRect(new Rect(bounds.Right, tile.Y, tile.Right, tile.Bottom), 0) != 0;
    }

    private static TilingWindowIdentity ObservePlacementOwner(nint window)
    {
        if (!IsWindow(window))
            return default;
        uint thread = GetWindowThreadProcessId(window, out uint process);
        return new TilingWindowIdentity(window, process, thread);
    }

    private bool OwnsPlacement(nint window)
    {
        uint thread = GetWindowThreadProcessId(window, out uint process);
        return _originals.MatchesOwner(window, process, thread);
    }

    /// <summary>Where a window was, for handing it back.</summary>
    private static WindowPlacement? ReadPlacement(nint window)
    {
        var placement = new WindowPlacement { Length = Marshal.SizeOf<WindowPlacement>() };
        return GetWindowPlacement(window, ref placement) ? placement : null;
    }

    /// <summary>
    /// Puts a window back where it was before Helios tiled it, maximized again if it was. A window minimized now stays
    /// minimized but restores to its old place; one hidden to the tray, or not responding, is left alone.
    /// </summary>
    private void Restore(nint window)
    {
        uint thread = GetWindowThreadProcessId(window, out uint process);
        if (!_originals.TryTake(window, process, thread, out var placement) || !IsWindow(window) || !IsWindowVisible(window)
            || TaskWindows.IsCloaked(window) || IsHungAppWindow(window))
            return;
        bool maximized = placement.ShowCmd == SwShowMaximized;
        if (IsIconic(window))
        {
            placement.ShowCmd = SwShowMinNoActive;
            placement.Flags = maximized ? placement.Flags | WpfRestoreToMaximized : placement.Flags & ~WpfRestoreToMaximized;
        }
        else
        {
            placement.ShowCmd = maximized ? SwShowMaximized : SwShowNoActivate;
        }
        placement.Length = Marshal.SizeOf<WindowPlacement>();
        SetWindowPlacement(window, ref placement);
    }

    private static TileRect? MonitorBounds(nint monitor)
    {
        var info = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
        if (!GetMonitorInfo(monitor, ref info))
            return null;
        var bounds = info.Monitor;
        return new TileRect(bounds.Left, bounds.Top, bounds.Right - bounds.Left, bounds.Bottom - bounds.Top);
    }

    private static TileRect? WorkArea(nint monitor)
    {
        var info = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
        if (!GetMonitorInfo(monitor, ref info))
            return null;
        var work = info.Work;
        return new TileRect(work.Left, work.Top, work.Right - work.Left, work.Bottom - work.Top);
    }

    // ---- Interop ----

    [StructLayout(LayoutKind.Sequential)]
    private readonly record struct Rect(int Left, int Top, int Right, int Bottom);

    [StructLayout(LayoutKind.Sequential)]
    private struct Point
    {
        public int X, Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WindowPlacement
    {
        public int Length;
        public uint Flags;
        public int ShowCmd;
        public Point MinPosition;
        public Point MaxPosition;
        public Rect NormalPosition;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo
    {
        public int Size;
        public Rect Monitor;
        public Rect Work;
        public uint Flags;
    }

    private delegate void WinEventProc(nint hook, uint eventType, nint window, int objectId, int childId, uint thread, uint time);
    private delegate bool EnumProc(nint window, nint data);

    [DllImport("user32.dll")] private static extern nint SetWinEventHook(uint min, uint max, nint module, WinEventProc proc, uint process, uint thread, uint flags);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool UnhookWinEvent(nint hook);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool EnumWindows(EnumProc proc, nint data);
    [DllImport("user32.dll")] private static extern nint GetForegroundWindow();
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(nint window, out uint processId);
    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")] private static extern nint GetWindowLongPtr(nint window, int index);
    [DllImport("user32.dll")] private static extern nint GetWindow(nint window, uint command);
    [DllImport("user32.dll")] private static extern nint GetAncestor(nint window, uint flags);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsWindow(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsIconic(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsZoomed(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool ShowWindowAsync(nint window, int command);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool GetWindowRect(nint window, out Rect rect);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool SetWindowPos(nint window, nint after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] private static extern nint MonitorFromPoint(Point point, uint flags);
    [DllImport("user32.dll")] private static extern nint MonitorFromRect(in Rect rect, uint flags);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool GetWindowPlacement(nint window, ref WindowPlacement placement);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool SetWindowPlacement(nint window, ref WindowPlacement placement);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsWindowVisible(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsHungAppWindow(nint window);
    [DllImport("user32.dll")] private static extern nint MonitorFromWindow(nint window, uint flags);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool GetMonitorInfo(nint monitor, ref MonitorInfo info);
    [DllImport("user32.dll")] private static extern int GetSystemMetrics(int index);
    [DllImport("shcore.dll")] private static extern int GetDpiForMonitor(nint monitor, int type, out uint dpiX, out uint dpiY);
    [DllImport("dwmapi.dll")] private static extern int DwmGetWindowAttribute(nint window, int attribute, out Rect value, int size);
    [DllImport("dwmapi.dll")] private static extern int DwmSetWindowAttribute(nint window, int attribute, ref uint value, int size);
}
