namespace Helios.Library;

/// <summary>How Helios arranges app windows on a screen when tiling is on.</summary>
public enum TilingLayout
{
    /// <summary>Each new window splits the focused one in half, across its longer side, so tiles spiral inward.</summary>
    Dwindle,
    /// <summary>One large window on the left; the rest share a stack on the right.</summary>
    Master,
    /// <summary>
    /// An endless row of columns that scrolls sideways to keep the focused window in view. Nothing is ever squeezed:
    /// opening a window adds a column instead of shrinking the others.
    /// </summary>
    Columns,
}

/// <summary>Space between tiled windows and around the screen edge.</summary>
public enum TilingGaps { None, Small, Medium, Large }

/// <summary>How the app switcher presents open windows.</summary>
public enum SwitcherStyle
{
    /// <summary>A ring of app icons with a live preview of the selected window in the middle.</summary>
    Ring,
    /// <summary>A scrolling row of live window frames, the selected one outlined by a focus ring.</summary>
    Frames,
}

public enum TileDirection { Left, Right, Up, Down }

/// <summary>A rectangle in physical pixels.</summary>
public readonly record struct TileRect(int X, int Y, int Width, int Height)
{
    public int Right => X + Width;
    public int Bottom => Y + Height;
    public bool IsEmpty => Width <= 0 || Height <= 0;
    public double CenterX => X + Width / 2.0;
    public double CenterY => Y + Height / 2.0;

    public TileRect Deflate(int amount) =>
        new(X + amount, Y + amount, Math.Max(0, Width - 2 * amount), Math.Max(0, Height - 2 * amount));

    public bool Intersects(TileRect other) => X < other.Right && other.X < Right && Y < other.Bottom && other.Y < Bottom;

    public bool Contains(int x, int y) => x >= X && x < Right && y >= Y && y < Bottom;
}

/// <summary>Where one window goes.</summary>
/// <param name="OnScreen">
/// False for a column scrolled out of view in <see cref="TilingLayout.Columns"/>. The shell parks such windows out of
/// sight (they keep running and keep their live previews) and brings them back as the row scrolls.
/// </param>
public readonly record struct TilePlacement(long Window, TileRect Rect, bool OnScreen);

/// <summary>What the shell knows about a top-level window when deciding whether to tile it.</summary>
/// <param name="SwitcherCandidate">It is a window Alt+Tab would list (<see cref="SwitcherPolicy.IsCandidate"/>).</param>
/// <param name="Resizable">WS_THICKFRAME.</param>
/// <param name="Maximizable">WS_MAXIMIZEBOX. Dialogs, splash screens and tool palettes have none.</param>
/// <param name="Owned">It has an owner window: a dialog or a secondary window of another app window.</param>
/// <param name="Topmost">WS_EX_TOPMOST: picture-in-picture players, overlays and similar.</param>
/// <param name="Helios">One of Helios's own windows.</param>
/// <param name="Game">The game Helios launched, or the window of a running game session.</param>
public readonly record struct TileCandidate(
    bool SwitcherCandidate,
    bool Resizable,
    bool Maximizable,
    bool Owned,
    bool Topmost,
    bool Helios,
    bool Game,
    string? ClassName);

/// <summary>Which windows Helios tiles and when tiling runs.</summary>
public static class TilingPolicy
{
    // Windows that pass the generic rules but are transient system surfaces.
    private static readonly HashSet<string> FloatingClasses = new(StringComparer.Ordinal)
    {
        "#32770",                 // Standard dialogs.
        "OperationStatusWindow",  // File copy progress.
        "ConsoleWindowClass_Hidden",
    };

    /// <summary>
    /// Tile ordinary app windows only: ones Alt+Tab lists, that the user can resize and maximize, with no owner and not
    /// pinned on top. Games, Helios itself, dialogs and splash screens float.
    /// </summary>
    public static bool ShouldTile(TileCandidate window) =>
        window.SwitcherCandidate && window.Resizable && window.Maximizable && !window.Owned && !window.Topmost
        && !window.Helios && !window.Game && (window.ClassName is null || !FloatingClasses.Contains(window.ClassName));

    /// <summary>Tiling runs in Xbox mode, and on the desktop only when that is turned on too.</summary>
    public static bool IsActive(bool enabled, bool onDesktop, bool xboxMode) => enabled && (xboxMode || onDesktop);

    /// <summary>Inner gap and outer margin in physical pixels for a display scale.</summary>
    public static (int Inner, int Outer) Pixels(TilingGaps gaps, double scale)
    {
        (double inner, double outer) = gaps switch
        {
            TilingGaps.None => (0, 0),
            TilingGaps.Medium => (10, 14),
            TilingGaps.Large => (18, 26),
            _ => (5, 8),
        };
        scale = scale > 0 ? scale : 1;
        return ((int)Math.Round(inner * scale), (int)Math.Round(outer * scale));
    }

    public static string Label(TilingLayout layout) => layout switch
    {
        TilingLayout.Master => "Master and stack",
        TilingLayout.Columns => "Scrolling columns",
        _ => "Dwindle",
    };

    public static string Label(TilingGaps gaps) => gaps switch
    {
        TilingGaps.None => "None",
        TilingGaps.Medium => "Medium",
        TilingGaps.Large => "Large",
        _ => "Small",
    };

    public static string Label(SwitcherStyle style) => style == SwitcherStyle.Frames ? "Frames" : "Ring";

    public static string Describe(TilingLayout layout) => layout switch
    {
        TilingLayout.Master => "The main app takes the left of the screen and the others stack on the right. Moving another window onto the main tile makes it the main app.",
        TilingLayout.Columns => "Each app is a column on an endless row that scrolls to keep the focused one in view, so opening an app never squeezes the others. Resizing changes the focused column's width.",
        _ => "Each new app splits the focused one in half across its longer side, so tiles spiral inward. Resizing moves the split.",
    };

    /// <summary>
    /// The session mutex whoever tiles holds: this hub's tiler or Helios Desktop's (<c>tiler_win32.rs</c>). The two
    /// never run together; the one that finds it taken stays off.
    /// </summary>
    public const string SessionMutexName = @"Local\HeliosTiler";

    /// <summary>The keyboard shortcuts, as Settings lists them.</summary>
    public const string Shortcuts =
        "Win+Arrow focuses the next window that way, Win+Shift+Arrow moves the window, Win+Ctrl+Arrow resizes it, " +
        "Win+F fills the screen with it, Win+Shift+F floats it, Win+Q closes it and Win+Tab opens the app switcher. " +
        "Drag a window onto another to swap them.";
}

/// <summary>
/// The tiled windows on one screen and how they are arranged. Pure state: the shell feeds it window ids and a work
/// area and applies the placements it returns, so every layout rule is unit tested.
/// </summary>
public sealed class TilingWorkspace
{
    /// <summary>How far one resize step moves a split or widens a column.</summary>
    public const double ResizeStep = 1 / 12.0;
    public const double MinRatio = .15, MaxRatio = .85;
    public const double MinColumnWidth = 1 / 3.0, MaxColumnWidth = 1;
    public const double DefaultColumnWidth = .5;
    public const double DefaultMasterRatio = .55;

    /// <summary>
    /// The smallest tile edge, in physical pixels, a split will produce. Below it the gap shrinks first; when even a
    /// gapless split cannot give both sides this much, the two halves overlap in the same space instead (the focused
    /// one in front), so a tile is never empty or negative.
    /// </summary>
    public const int MinTile = 48;

    private readonly List<long> _windows = [];
    private readonly Dictionary<long, double> _columnWidths = [];
    private readonly Dictionary<long, TileRect> _arranged = [];
    private Node? _root;
    private TileRect _fullscreenRect;
    private double _masterRatio = DefaultMasterRatio;
    private int _scroll;
    private bool _scrollCentered = true;

    private sealed class Node
    {
        internal long Window;
        internal Node? Parent, First, Second;
        internal double Ratio = .5;

        /// <summary>Side by side (true) or stacked, as last arranged. Dwindle picks the axis from the space it has.</summary>
        internal bool SideBySide = true;

        internal bool IsLeaf => First is null;
    }

    public TilingWorkspace(TilingLayout layout = TilingLayout.Dwindle) => Layout = layout;

    public TilingLayout Layout { get; set; }

    /// <summary>Tiled windows in the order they were added (Master: the first is the main window; Columns: left to right).</summary>
    public IReadOnlyList<long> Windows => _windows;

    public int Count => _windows.Count;

    public long? Focused { get; private set; }

    /// <summary>A window that fills the screen above the others until it is toggled back or loses focus.</summary>
    public long? Fullscreen { get; private set; }

    public bool Contains(long window) => _windows.Contains(window);

    /// <summary>Adds a window next to the focused one and focuses it.</summary>
    public bool Add(long window)
    {
        if (_windows.Contains(window))
            return false;
        long? anchor = Focused is { } focused && _windows.Contains(focused) ? focused : _windows.Count > 0 ? _windows[^1] : null;
        // Master and Columns insert after the focused window, so a new app opens beside what you are working on.
        int at = anchor is { } a ? _windows.IndexOf(a) + 1 : _windows.Count;
        _windows.Insert(at, window);
        _columnWidths[window] = DefaultColumnWidth;
        InsertLeaf(window, anchor);
        Focused = window;
        Fullscreen = null;
        return true;
    }

    /// <summary>Removes a window. Focus passes to its neighbor, as it would when the window closes.</summary>
    public bool Remove(long window)
    {
        int index = _windows.IndexOf(window);
        if (index < 0)
            return false;
        _windows.RemoveAt(index);
        _columnWidths.Remove(window);
        _arranged.Remove(window);
        RemoveLeaf(window);
        if (Fullscreen == window)
            Fullscreen = null;
        if (Focused == window)
            Focused = _windows.Count == 0 ? null : _windows[Math.Clamp(index - 1, 0, _windows.Count - 1)];
        return true;
    }

    /// <summary>Marks a window focused. Focusing another window leaves full screen, as the other window comes forward.</summary>
    public bool Focus(long window)
    {
        if (!_windows.Contains(window))
            return false;
        if (Fullscreen is { } full && full != window)
            Fullscreen = null;
        bool changed = Focused != window;
        Focused = window;
        return changed;
    }

    /// <summary>Leaves full screen, for instance because a floating window took focus.</summary>
    public bool ExitFullscreen()
    {
        if (Fullscreen is null)
            return false;
        Fullscreen = null;
        return true;
    }

    public bool ToggleFullscreen()
    {
        if (Focused is not { } focused)
            return false;
        Fullscreen = Fullscreen == focused ? null : focused;
        return true;
    }

    /// <summary>
    /// The window next to the focused one in a direction, judged from the last arrangement: the nearest window whose
    /// edge faces the focused one and that overlaps it across the other axis, else the nearest one that way at all.
    /// </summary>
    public long? Neighbor(TileDirection direction)
    {
        if (Focused is not { } focused || !_arranged.TryGetValue(focused, out var from))
            return null;
        long? best = null;
        (int Overlapping, double Gap, double Offset) bestScore = (2, double.MaxValue, double.MaxValue);
        foreach (var (window, rect) in _arranged)
        {
            if (window == focused)
                continue;
            double gap, offset, overlap;
            switch (direction)
            {
                case TileDirection.Left:
                    gap = from.X - rect.Right; offset = Math.Abs(rect.CenterY - from.CenterY);
                    overlap = Math.Min(from.Bottom, rect.Bottom) - Math.Max(from.Y, rect.Y);
                    if (rect.CenterX >= from.CenterX) continue;
                    break;
                case TileDirection.Right:
                    gap = rect.X - from.Right; offset = Math.Abs(rect.CenterY - from.CenterY);
                    overlap = Math.Min(from.Bottom, rect.Bottom) - Math.Max(from.Y, rect.Y);
                    if (rect.CenterX <= from.CenterX) continue;
                    break;
                case TileDirection.Up:
                    gap = from.Y - rect.Bottom; offset = Math.Abs(rect.CenterX - from.CenterX);
                    overlap = Math.Min(from.Right, rect.Right) - Math.Max(from.X, rect.X);
                    if (rect.CenterY >= from.CenterY) continue;
                    break;
                default:
                    gap = rect.Y - from.Bottom; offset = Math.Abs(rect.CenterX - from.CenterX);
                    overlap = Math.Min(from.Right, rect.Right) - Math.Max(from.X, rect.X);
                    if (rect.CenterY <= from.CenterY) continue;
                    break;
            }
            var score = (overlap > 0 ? 0 : 1, Math.Max(0, gap), offset);
            if (score.CompareTo(bestScore) < 0)
            {
                bestScore = score;
                best = window;
            }
        }
        return best;
    }

    /// <summary>Swaps the focused window with its neighbor in a direction. Focus stays with the moved window.</summary>
    public bool Swap(TileDirection direction) => Neighbor(direction) is { } other && Swap(Focused!.Value, other);

    /// <summary>Exchanges two windows' places (drag one onto another, or a keyboard move).</summary>
    public bool Swap(long first, long second)
    {
        int a = _windows.IndexOf(first), b = _windows.IndexOf(second);
        if (a < 0 || b < 0 || a == b)
            return false;
        (_windows[a], _windows[b]) = (_windows[b], _windows[a]);
        var leafA = Find(_root, first);
        var leafB = Find(_root, second);
        if (leafA is not null && leafB is not null)
            (leafA.Window, leafB.Window) = (leafB.Window, leafA.Window);
        (_columnWidths[first], _columnWidths[second]) = (_columnWidths[second], _columnWidths[first]);
        return true;
    }

    /// <summary>
    /// Moves the focused window's split in a direction: Dwindle moves the nearest split on that axis, Master moves the
    /// main window's edge, and Columns widens (Right) or narrows (Left) the focused column.
    /// </summary>
    public bool Resize(TileDirection direction)
    {
        if (Focused is not { } focused)
            return false;
        double step = direction is TileDirection.Right or TileDirection.Down ? ResizeStep : -ResizeStep;
        switch (Layout)
        {
            case TilingLayout.Columns:
                if (direction is TileDirection.Up or TileDirection.Down)
                    return false;
                double width = Math.Clamp(_columnWidths[focused] + step, MinColumnWidth, MaxColumnWidth);
                if (Math.Abs(width - _columnWidths[focused]) < 1e-9)
                    return false;
                _columnWidths[focused] = width;
                return true;
            case TilingLayout.Master:
                if (direction is TileDirection.Up or TileDirection.Down || _windows.Count < 2)
                    return false;
                double ratio = Math.Clamp(_masterRatio + step, MinRatio, MaxRatio);
                bool moved = Math.Abs(ratio - _masterRatio) > 1e-9;
                _masterRatio = ratio;
                return moved;
            default:
                bool sideBySide = direction is TileDirection.Left or TileDirection.Right;
                for (var node = Find(_root, focused)?.Parent; node is not null; node = node.Parent)
                {
                    if (node.SideBySide != sideBySide)
                        continue;
                    double next = Math.Clamp(node.Ratio + step, MinRatio, MaxRatio);
                    if (Math.Abs(next - node.Ratio) < 1e-9)
                        return false;
                    node.Ratio = next;
                    return true;
                }
                return false;
        }
    }

    /// <summary>The focused column's width as a share of the screen (Columns).</summary>
    public double ColumnWidth(long window) => _columnWidths.GetValueOrDefault(window, DefaultColumnWidth);

    /// <summary>
    /// The window shown at a point, for drag and drop. A full-screen window covers the others; otherwise the window
    /// whose tile contains the point. (Keyboard neighbors keep using the tiles, so moving focus out of a full-screen
    /// window goes to the tile beside it.)
    /// </summary>
    public long? WindowAt(int x, int y, long except = 0)
    {
        if (Fullscreen is { } full && full != except && _fullscreenRect.Contains(x, y))
            return full;
        foreach (var (window, rect) in _arranged)
            if (window != except && rect.Contains(x, y))
                return window;
        return null;
    }

    /// <summary>Lays every window out in <paramref name="area"/> (the screen's work area, in physical pixels).</summary>
    public IReadOnlyList<TilePlacement> Arrange(TileRect area, int innerGap, int outerGap)
    {
        _arranged.Clear();
        var placements = new List<TilePlacement>(_windows.Count);
        if (_windows.Count == 0 || area.IsEmpty)
            return placements;
        var inner = area.Deflate(Math.Max(0, outerGap));
        innerGap = Math.Max(0, innerGap);
        switch (Layout)
        {
            case TilingLayout.Master: ArrangeMaster(inner, innerGap, placements); break;
            case TilingLayout.Columns: ArrangeColumns(inner, innerGap, placements); break;
            default: ArrangeDwindle(_root, inner, innerGap, placements); break;
        }
        foreach (var placement in placements)
            _arranged[placement.Window] = placement.Rect;
        if (Fullscreen is { } full)
        {
            int index = placements.FindIndex(placement => placement.Window == full);
            if (index >= 0)
            {
                placements[index] = new TilePlacement(full, inner, true);
                _fullscreenRect = inner;
            }
        }
        return placements;
    }

    private void ArrangeMaster(TileRect area, int gap, List<TilePlacement> placements)
    {
        if (_windows.Count == 1)
        {
            placements.Add(new TilePlacement(_windows[0], area, true));
            return;
        }
        int mainWidth = (int)Math.Round((area.Width - gap) * _masterRatio);
        placements.Add(new TilePlacement(_windows[0], area with { Width = mainWidth }, true));
        var stack = new TileRect(area.X + mainWidth + gap, area.Y, area.Width - mainWidth - gap, area.Height);
        foreach (var (window, rect) in _windows.Skip(1).Zip(Split(stack, _windows.Count - 1, gap, sideBySide: false)))
            placements.Add(new TilePlacement(window, rect, true));
    }

    private void ArrangeColumns(TileRect area, int gap, List<TilePlacement> placements)
    {
        // Column widths are shares of the screen including one gap, so two half columns fill it exactly.
        var widths = _windows.Select(window => Math.Max(1, (int)Math.Round((area.Width + gap) * _columnWidths[window]) - gap)).ToArray();
        var starts = new int[widths.Length];
        int total = 0;
        for (int index = 0; index < widths.Length; index++)
        {
            starts[index] = total;
            total += widths[index] + (index < widths.Length - 1 ? gap : 0);
        }
        if (total <= area.Width)
        {
            // Everything fits: center the row, like a short shelf.
            _scroll = -(area.Width - total) / 2;
            _scrollCentered = true;
        }
        else
        {
            if (_scrollCentered)
                _scroll = 0;
            _scrollCentered = false;
            int focusedIndex = Focused is { } focused ? Math.Max(0, _windows.IndexOf(focused)) : 0;
            int left = starts[focusedIndex], right = left + widths[focusedIndex];
            // Scroll as little as possible to bring the focused column fully into view.
            if (left < _scroll)
                _scroll = left;
            else if (right > _scroll + area.Width)
                _scroll = right - area.Width;
            _scroll = Math.Clamp(_scroll, 0, total - area.Width);
        }
        for (int index = 0; index < widths.Length; index++)
        {
            var rect = new TileRect(area.X + starts[index] - _scroll, area.Y, widths[index], area.Height);
            placements.Add(new TilePlacement(_windows[index], rect, rect.Intersects(area)));
        }
    }

    private static void ArrangeDwindle(Node? node, TileRect area, int gap, List<TilePlacement> placements)
    {
        if (node is null)
            return;
        if (node.IsLeaf)
        {
            placements.Add(new TilePlacement(node.Window, area, true));
            return;
        }
        node.SideBySide = area.Width >= area.Height;
        int length = node.SideBySide ? area.Width : area.Height;
        if (length < MinTile * 2)
        {
            // No room for two usable tiles: both halves share the space, overlapping.
            ArrangeDwindle(node.First, area, gap, placements);
            ArrangeDwindle(node.Second, area, gap, placements);
            return;
        }
        gap = Math.Min(gap, length - MinTile * 2);
        int first = Math.Clamp((int)Math.Round((length - gap) * node.Ratio), MinTile, length - gap - MinTile);
        int second = length - gap - first;
        var (a, b) = node.SideBySide
            ? (area with { Width = first }, new TileRect(area.X + first + gap, area.Y, second, area.Height))
            : (area with { Height = first }, new TileRect(area.X, area.Y + first + gap, area.Width, second));
        ArrangeDwindle(node.First, a, gap, placements);
        ArrangeDwindle(node.Second, b, gap, placements);
    }

    /// <summary>Equal slices with gaps between them; the last slice takes any rounding remainder.</summary>
    private static IEnumerable<TileRect> Split(TileRect area, int count, int gap, bool sideBySide)
    {
        int length = sideBySide ? area.Width : area.Height;
        if (length < MinTile * count)
        {
            // Too many windows for usable slices: they share the stack's space, overlapping.
            for (int index = 0; index < count; index++)
                yield return area;
            yield break;
        }
        if (count > 1)
            gap = Math.Min(gap, (length - MinTile * count) / (count - 1));
        int each = (length - gap * (count - 1)) / count;
        int position = 0;
        for (int index = 0; index < count; index++)
        {
            int size = index == count - 1 ? Math.Max(0, length - position) : each;
            yield return sideBySide
                ? new TileRect(area.X + position, area.Y, size, area.Height)
                : new TileRect(area.X, area.Y + position, area.Width, size);
            position += size + gap;
        }
    }

    // ---- Dwindle tree ----

    private void InsertLeaf(long window, long? anchor)
    {
        var leaf = new Node { Window = window };
        if (_root is null)
        {
            _root = leaf;
            return;
        }
        var target = (anchor is { } a ? Find(_root, a) : null) ?? LastLeaf(_root);
        // The anchor's leaf becomes a split: the old window keeps the first half, the new one takes the second.
        var split = new Node { Parent = target.Parent, First = target, Second = leaf, SideBySide = target.Parent?.SideBySide != true };
        if (target.Parent is { } parent)
        {
            if (parent.First == target)
                parent.First = split;
            else
                parent.Second = split;
        }
        else
        {
            _root = split;
        }
        target.Parent = split;
        leaf.Parent = split;
    }

    private void RemoveLeaf(long window)
    {
        var leaf = Find(_root, window);
        if (leaf is null)
            return;
        var parent = leaf.Parent;
        if (parent is null)
        {
            _root = null;
            return;
        }
        var sibling = parent.First == leaf ? parent.Second! : parent.First!;
        sibling.Parent = parent.Parent;
        if (parent.Parent is { } grandparent)
        {
            if (grandparent.First == parent)
                grandparent.First = sibling;
            else
                grandparent.Second = sibling;
        }
        else
        {
            _root = sibling;
        }
    }

    private static Node? Find(Node? node, long window)
    {
        if (node is null)
            return null;
        if (node.IsLeaf)
            return node.Window == window ? node : null;
        return Find(node.First, window) ?? Find(node.Second, window);
    }

    private static Node LastLeaf(Node node)
    {
        while (!node.IsLeaf)
            node = node.Second!;
        return node;
    }
}
