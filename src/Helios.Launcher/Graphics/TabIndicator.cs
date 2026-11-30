using System.Numerics;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// The selected-tab pill and its accent underline. Both are composition shapes, so the pill can spring to a tab
/// of a different width while keeping perfectly round ends.
/// </summary>
internal sealed class TabIndicator
{
    private const float UnderlineWidth = 18;
    private readonly ShapeVisual _visual;
    private readonly CompositionRoundedRectangleGeometry _pill, _underline;
    private readonly CompositionColorBrush _pillBrush, _accentBrush;
    private bool _placed;

    internal TabIndicator(FrameworkElement host)
    {
        var compositor = Motion.Compositor;
        _visual = compositor.CreateShapeVisual();
        _pill = compositor.CreateRoundedRectangleGeometry();
        _underline = compositor.CreateRoundedRectangleGeometry();
        _underline.Size = new Vector2(UnderlineWidth, 3);
        _underline.CornerRadius = new Vector2(1.5f, 1.5f);
        _pillBrush = compositor.CreateColorBrush(WinColor.FromArgb(0x24, 255, 255, 255));
        _accentBrush = compositor.CreateColorBrush(WinColor.FromArgb(255, 255, 184, 107));
        var pill = compositor.CreateSpriteShape(_pill);
        pill.FillBrush = _pillBrush;
        var underline = compositor.CreateSpriteShape(_underline);
        underline.FillBrush = _accentBrush;
        _visual.Shapes.Add(pill);
        _visual.Shapes.Add(underline);
        ElementCompositionPreview.SetElementChildVisual(host, _visual);
        host.SizeChanged += (_, args) =>
        {
            _visual.Size = new Vector2((float)args.NewSize.Width, (float)args.NewSize.Height);
            float height = (float)args.NewSize.Height;
            _pill.CornerRadius = new Vector2(height / 2, height / 2);
        };
    }

    internal void SetColors(WinColor pill, WinColor accent)
    {
        _pillBrush.Color = pill;
        _accentBrush.Color = accent;
    }

    /// <summary>Moves to a tab at <paramref name="x"/> (relative to the host) with the given width.</summary>
    internal void MoveTo(float x, float width, float height)
    {
        var size = new Vector2(width, height);
        var offset = new Vector2(x, 0);
        var line = new Vector2(x + (width - UnderlineWidth) / 2, height - 6);
        if (!_placed || !Motion.Enabled)
        {
            _placed = true;
            _pill.Size = size;
            _pill.Offset = offset;
            _underline.Offset = line;
            return;
        }
        Spring(_pill, "Size", size, .78f);
        Spring(_pill, "Offset", offset, .72f);
        // The underline trails the pill slightly, which reads as weight.
        Spring(_underline, "Offset", line, .62f, 55);
    }

    private static void Spring(CompositionObject target, string property, Vector2 to, float damping, double periodMs = 48)
    {
        var spring = Motion.Compositor.CreateSpringVector2Animation();
        spring.FinalValue = to;
        spring.DampingRatio = damping;
        spring.Period = TimeSpan.FromMilliseconds(periodMs);
        target.StartAnimation(property, spring);
    }
}
