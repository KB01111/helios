using System.Numerics;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// The selected-item pill and its accent mark. Both are composition shapes, so the pill can spring to an item of a
/// different size while keeping its rounded ends. Horizontal tabs get an underline; a vertical list (the Settings
/// sidebar) gets a bar on the leading edge. The mark trails the pill slightly, which reads as weight.
/// </summary>
internal sealed class TabIndicator
{
    private const float MarkLength = 18;
    private const float MarkThickness = 3;
    private readonly ShapeVisual _visual;
    private readonly CompositionRoundedRectangleGeometry _pill, _mark;
    private readonly CompositionColorBrush _pillBrush, _accentBrush;
    private bool _placed;
    private bool _vertical;

    internal TabIndicator(FrameworkElement host, bool vertical = false)
    {
        var compositor = Motion.Compositor;
        _vertical = vertical;
        _visual = compositor.CreateShapeVisual();
        _pill = compositor.CreateRoundedRectangleGeometry();
        _mark = compositor.CreateRoundedRectangleGeometry();
        _mark.CornerRadius = new Vector2(MarkThickness / 2, MarkThickness / 2);
        _pillBrush = compositor.CreateColorBrush(WinColor.FromArgb(0x24, 255, 255, 255));
        _accentBrush = compositor.CreateColorBrush(WinColor.FromArgb(255, 255, 184, 107));
        var pill = compositor.CreateSpriteShape(_pill);
        pill.FillBrush = _pillBrush;
        var mark = compositor.CreateSpriteShape(_mark);
        mark.FillBrush = _accentBrush;
        _visual.Shapes.Add(pill);
        _visual.Shapes.Add(mark);
        ElementCompositionPreview.SetElementChildVisual(host, _visual);
        host.SizeChanged += (_, args) => _visual.Size = new Vector2((float)args.NewSize.Width, (float)args.NewSize.Height);
    }

    /// <summary>Switches between an underline (tabs in a row) and a side bar (a list), for layouts that reflow.</summary>
    internal bool Vertical
    {
        get => _vertical;
        set
        {
            if (_vertical == value)
                return;
            _vertical = value;
            _placed = false; // Jump to the next position instead of springing across the reflow.
        }
    }

    internal void SetColors(WinColor pill, WinColor accent)
    {
        _pillBrush.Color = pill;
        _accentBrush.Color = accent;
    }

    internal void Hide() => _visual.IsVisible = false;

    /// <summary>Moves to an item at (<paramref name="x"/>, <paramref name="y"/>) relative to the host.</summary>
    internal void MoveTo(float x, float y, float width, float height)
    {
        _visual.IsVisible = true;
        var size = new Vector2(width, height);
        var offset = new Vector2(x, y);
        float radius = _vertical ? Math.Min(14, height / 2) : height / 2;
        var markSize = _vertical ? new Vector2(MarkThickness, MarkLength) : new Vector2(MarkLength, MarkThickness);
        var markOffset = _vertical
            ? new Vector2(x + 7, y + (height - MarkLength) / 2)
            : new Vector2(x + (width - MarkLength) / 2, y + height - 6);
        _pill.CornerRadius = new Vector2(radius, radius);
        _mark.Size = markSize;
        if (!_placed || !Motion.Enabled)
        {
            _placed = true;
            foreach (var target in new CompositionObject[] { _pill, _mark })
            {
                target.StopAnimation("Size");
                target.StopAnimation("Offset");
            }
            _pill.Size = size;
            _pill.Offset = offset;
            _mark.Offset = markOffset;
            return;
        }
        Spring(_pill, "Size", size, .78f);
        Spring(_pill, "Offset", offset, .72f);
        Spring(_mark, "Offset", markOffset, .62f, 55);
    }

    /// <summary>The horizontal tabs only ever move sideways.</summary>
    internal void MoveTo(float x, float width, float height) => MoveTo(x, 0, width, height);

    private static void Spring(CompositionObject target, string property, Vector2 to, float damping, double periodMs = 48)
    {
        var spring = Motion.Compositor.CreateSpringVector2Animation();
        spring.FinalValue = to;
        spring.DampingRatio = damping;
        spring.Period = Motion.Ms(periodMs);
        target.StartAnimation(property, spring);
    }
}
