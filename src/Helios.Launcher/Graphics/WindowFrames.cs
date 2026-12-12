using System.Numerics;
using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// The frames switcher: open windows as a row of live frames, like columns on a scrolling desktop, with a focus ring
/// around the selected one. One compositor property set holds the row's scroll and the ring's position; every frame and
/// the ring follow it through expressions, so moving the selection is a pair of springs on the GPU with no per-frame
/// work on the UI thread. Each frame shows a DWM live preview of its window, placed once the row has settled (DWM draws
/// previews in fixed screen rectangles, so they step aside while the row scrolls and fade back in where it lands).
/// </summary>
internal sealed class WindowFrames : ISwitcherView
{
    private const float RingPadding = 7, RingThickness = 3, PreviewInset = 4;
    private readonly GraphicsEngine _graphics;
    private readonly FrameworkElement _decorHost;
    private readonly Canvas _host;
    private readonly nint _window;
    private readonly CompositionPropertySet _strip;
    private readonly ContainerVisual _decor;
    private readonly ShapeVisual _ringVisual;
    private readonly CompositionRoundedRectangleGeometry _ringGeometry;
    private readonly CompositionSpriteShape _ringShape;
    private readonly SpriteVisual _glow;
    private readonly CompositionColorGradientStop _glowInner;
    private readonly CompositionColorGradientStop _glowOuter;
    private readonly CompositionColorBrush _ringBrush;

    // Built once and recolored per opening: moving the selection swaps references, it never allocates.
    private readonly SolidColorBrush _frameFill = new();
    private readonly SolidColorBrush _edgeRest = new();
    private readonly SolidColorBrush _edgeFocused = new();
    private readonly Vector3KeyFrameAnimation _pulseScale;
    private readonly ScalarKeyFrameAnimation _pulseOpacity;
    private SwitcherSurface? _surface;
    private readonly List<Frame> _frames = [];
    private FrameMetrics _metrics;
    private Vector2 _viewport;
    private float _top;
    private float _scroll;
    private double _rasterScale = 1;
    private int _selected;
    private int _hovered = -1;
    private int _settleGeneration;

    /// <summary>Cards are moving (opening, scrolling, closing a gap): DWM previews wait for them to land.</summary>
    private bool _settling;
    private bool _previewsWanted;

    /// <summary>
    /// <see cref="Host"/> rides the row's scroll through an expression; <see cref="Element"/>, the card inside it, takes
    /// the one-shot enter and commit animations. Kept apart because both animate Translation.
    /// </summary>
    private sealed class Frame(TaskWindow window, Grid host, Border element, Image icon, Image bigIcon)
    {
        internal TaskWindow Window { get; } = window;
        internal Grid Host { get; } = host;
        internal Border Element { get; } = element;
        internal Image Icon { get; } = icon;
        internal Image BigIcon { get; } = bigIcon;
        internal DwmThumbnail? Preview { get; set; }
    }

    internal WindowFrames(GraphicsEngine graphics, FrameworkElement decorHost, Canvas host, nint window)
    {
        _graphics = graphics;
        _decorHost = decorHost;
        _host = host;
        _window = window;
        var compositor = graphics.Compositor;
        _strip = compositor.CreatePropertySet();
        _strip.InsertScalar("Scroll", 0);
        _strip.InsertScalar("RingX", 0);
        _strip.InsertScalar("Open", 1);

        _decor = compositor.CreateContainerVisual();
        // An accent glow behind the selected frame: dark at rest, it flashes when the selection moves (Balanced, Ultra).
        var glow = compositor.CreateRadialGradientBrush();
        _glowInner = compositor.CreateColorGradientStop(0, WinColor.FromArgb(0x70, 37, 99, 235));
        _glowOuter = compositor.CreateColorGradientStop(1, WinColor.FromArgb(0, 37, 99, 235));
        glow.ColorStops.Add(_glowInner);
        glow.ColorStops.Add(_glowOuter);
        _glow = compositor.CreateSpriteVisual();
        _glow.Brush = glow;
        _glow.Opacity = 0;
        _decor.Children.InsertAtBottom(_glow);
        _pulseScale = compositor.CreateVector3KeyFrameAnimation();
        _pulseOpacity = compositor.CreateScalarKeyFrameAnimation();

        _ringGeometry = compositor.CreateRoundedRectangleGeometry();
        _ringShape = compositor.CreateSpriteShape(_ringGeometry);
        _ringShape.StrokeThickness = RingThickness;
        _ringBrush = compositor.CreateColorBrush(WinColor.FromArgb(255, 37, 99, 235));
        _ringShape.StrokeBrush = _ringBrush;
        _ringVisual = compositor.CreateShapeVisual();
        _ringVisual.Shapes.Add(_ringShape);
        _decor.Children.InsertAtTop(_ringVisual);
    }

    /// <summary>Show DWM live previews (Balanced and Ultra, not headless). Otherwise each frame shows its app's icon.</summary>
    internal bool LivePreviews { get; set; }

    public int Count => _frames.Count;
    public int Selected => _selected;
    public int Hovered => _hovered;
    public int Focused => _hovered >= 0 && _hovered < _frames.Count ? _hovered : _selected;

    public void Attach()
    {
        ElementCompositionPreview.SetElementChildVisual(_decorHost, _decor);
        BindDecor();
    }

    public void ApplySurface(SwitcherSurface surface)
    {
        _surface = surface;
        _ringBrush.Color = surface.ChipEdgeFocused.ToWin();
        _glowInner.Color = surface.Halo.WithAlpha(0x70).ToWin();
        _glowOuter.Color = surface.Halo.WithAlpha(0).ToWin();
        _frameFill.Color = surface.FrameFill.ToWin();
        _edgeRest.Color = surface.FrameEdge.ToWin();
        // The focused frame's edge brightens to the reflex; the accent ring around it marks the state.
        _edgeFocused.Color = surface.ReflexLit.ToWin();
    }

    private float GlowRest => _surface?.HaloRest ?? 0;
    private float GlowStep => _surface?.HaloStep ?? 0;

    /// <summary>Lays the row out for a viewport (the stage above the caption).</summary>
    internal void Measure(Vector2 viewport, FrameMetrics metrics)
    {
        _viewport = viewport;
        _metrics = metrics;
        _top = Math.Max(16, (viewport.Y - metrics.Height) / 2 + 12);
        float ringWidth = metrics.Width + RingPadding * 2, ringHeight = metrics.Height + RingPadding * 2;
        _ringVisual.Size = new Vector2(ringWidth + RingThickness * 2, ringHeight + RingThickness * 2);
        _ringGeometry.Offset = new Vector2(RingThickness);
        _ringGeometry.Size = new Vector2(ringWidth, ringHeight);
        _ringGeometry.CornerRadius = new Vector2(FrameRadius + RingPadding);
        _glow.Size = new Vector2(metrics.Width * 1.5f, metrics.Height * 1.7f);
        _glow.CenterPoint = new Vector3(_glow.Size / 2, 0);
        for (int index = 0; index < _frames.Count; index++)
            Place(_frames[index], index);
        _scroll = FrameStripLayout.Scroll(_scroll, Focused, _frames.Count, _viewport.X, _metrics);
        _strip.InsertScalar("Scroll", _scroll);
        _strip.InsertScalar("RingX", FrameStripLayout.FrameX(Focused, _metrics));
        BindDecor();
    }

    private float FrameRadius => Math.Clamp(_metrics.Height * .045f, 8, 16);

    public void Populate(IReadOnlyList<TaskWindow> windows, int selected, double rasterScale)
    {
        Clear();
        _rasterScale = Math.Max(1, rasterScale);
        foreach (var window in windows)
        {
            var frame = CreateFrame(window);
            _frames.Add(frame);
            _host.Children.Add(frame.Host);
            Place(frame, _frames.Count - 1);
            Bind(frame);
        }
        _selected = RingLayout.Wrap(selected, windows.Count);
        _hovered = -1;
        // Open with the selection already in view: no scroll on the way in.
        _scroll = FrameStripLayout.Scroll(FrameStripLayout.Scroll(0, 0, _frames.Count, _viewport.X, _metrics), _selected,
            _frames.Count, _viewport.X, _metrics);
        _strip.InsertScalar("Scroll", _scroll);
        _strip.InsertScalar("RingX", FrameStripLayout.FrameX(_selected, _metrics));
        UpdateEmphasis();
    }

    public void Clear()
    {
        HidePreviews();
        _strip.StopAnimation("Scroll");
        _strip.StopAnimation("RingX");
        _settleGeneration++;
        _settling = false;
        _frames.Clear();
        _host.Children.Clear();
    }

    // ---- Motion ----

    /// <summary>Frames rise into place one after another, outward from the selection, and the ring draws in.</summary>
    public void AnimateOpen()
    {
        _glow.IsVisible = _graphics.Profile.RingGlow && GlowStep > 0;
        _strip.StopAnimation("Open");
        _glow.StopAnimation("Scale");
        _glow.StopAnimation("Opacity");
        if (!Motion.Enabled)
        {
            _strip.InsertScalar("Open", 1);
            _glow.Scale = Vector3.One;
            _glow.Opacity = GlowRest;
            return;
        }
        const double duration = 220;
        const double stagger = 14;
        const int staggerLimit = 4;
        _strip.InsertScalar("Open", .68f);
        Motion.Scalar(_strip, "Open", 1, duration, Motion.Decelerate);
        int farthest = Math.Max(_selected, _frames.Count - 1 - _selected);
        var lastDelay = Motion.Ms(Math.Min(farthest, staggerLimit) * stagger);
        HoldPreviews(Motion.Transition(duration) + lastDelay);
        for (int index = 0; index < _frames.Count; index++)
        {
            int distance = Math.Abs(index - _selected);
            Motion.Enter(_frames[index].Element, new Vector3(0, 14, 0), duration, delayMs: Math.Min(distance, staggerLimit) * stagger,
                fromOpacity: 0, fromScale: .97f);
        }
        Pulse(strong: true);
    }

    public void Move(int direction)
    {
        if (_frames.Count < 2)
            return;
        int from = Focused;
        _hovered = -1;
        Select(RingLayout.Wrap(from + direction, _frames.Count));
        Pulse(strong: false);
    }

    /// <summary>Pointing at a frame moves the ring to it in place; the row only scrolls for keys, buttons and dwell.</summary>
    public void SetHover(int index)
    {
        if (index >= _frames.Count)
            index = -1;
        if (index == _hovered)
            return;
        _hovered = index;
        MoveRing(Focused);
        UpdateEmphasis();
    }

    public bool TurnTo(int index)
    {
        if (index < 0 || index >= _frames.Count)
            return false;
        _hovered = -1;
        bool changed = index != _selected;
        Select(index);
        if (changed)
            Pulse(strong: false);
        return changed;
    }

    /// <summary>The chosen frame swells toward the viewer while the others sink away.</summary>
    public void AnimateCommit(int chosen)
    {
        if (!Motion.Enabled)
            return;
        Motion.Scalar(_ringVisual, "Opacity", 0, 160, Motion.EaseIn);
        Motion.Scalar(_glow, "Opacity", 0, 160, Motion.EaseIn);
        for (int index = 0; index < _frames.Count; index++)
        {
            var element = _frames[index].Element;
            if (index == chosen)
            {
                Motion.SpringScale(element, 1.08f, damping: .9f, periodMs: 50);
            }
            else
            {
                Motion.Fade(element, 0, 180);
                Motion.SpringScale(element, .94f, damping: 1, periodMs: 45);
            }
        }
    }

    public void AnimateCancel()
    {
        if (!Motion.Enabled)
            return;
        Motion.Scalar(_strip, "Open", .62f, 150, Motion.EaseIn);
        foreach (var frame in _frames)
            Motion.SpringScale(frame.Element, .96f, damping: 1, periodMs: 45);
    }

    /// <summary>The frame folds away and the row closes the gap.</summary>
    public void RemoveAt(int target, Action removed)
    {
        if (target < 0 || target >= _frames.Count)
            return;
        var frame = _frames[target];
        _hovered = -1;
        frame.Preview?.Dispose();
        frame.Preview = null;
        void Finish()
        {
            int index = _frames.IndexOf(frame);
            if (index < 0)
                return;
            _frames.RemoveAt(index);
            _host.Children.Remove(frame.Host);
            for (int position = 0; position < _frames.Count; position++)
            {
                Place(_frames[position], position);
                if (position >= index && Motion.Enabled)
                    Motion.Enter(_frames[position].Element, new Vector3(_metrics.Width + _metrics.Gap, 0, 0), 320, fromOpacity: 1);
            }
            if (_frames.Count > 0)
                Select(Math.Min(index, _frames.Count - 1));
            if (Motion.Enabled)
                HoldPreviews(330); // The cards beside the gap slide over, even when the row does not scroll.
            removed();
        }
        if (!Motion.Enabled)
        {
            Finish();
            return;
        }
        Motion.Fade(frame.Element, 0, 200);
        Motion.SpringScale(frame.Element, .85f, damping: 1, periodMs: 45);
        Motion.After(210, Finish);
    }

    public int ItemAt(Vector2 point, bool forClick = false)
    {
        for (int index = 0; index < _frames.Count; index++)
        {
            float x = _scroll + FrameStripLayout.FrameX(index, _metrics);
            if (point.X >= x && point.X <= x + _metrics.Width && point.Y >= _top && point.Y <= _top + _metrics.Height)
                return index;
        }
        return -1;
    }

    private void Select(int index)
    {
        _selected = index;
        MoveRing(index);
        float next = FrameStripLayout.Scroll(_scroll, index, _frames.Count, _viewport.X, _metrics);
        if (Math.Abs(next - _scroll) > .5f)
        {
            _scroll = next;
            if (Motion.Enabled)
            {
                Spring(_strip, "Scroll", next, damping: .82f, periodMs: 55);
                HoldPreviews(260);
            }
            else
            {
                _strip.InsertScalar("Scroll", next);
            }
        }
        UpdateEmphasis();
    }

    /// <summary>
    /// DWM previews sit in fixed screen rectangles and cannot ride compositor animations: they step aside while cards
    /// move and come back where the cards land. The newest hold wins.
    /// </summary>
    private void HoldPreviews(double milliseconds) => HoldPreviews(Motion.Ms(milliseconds));

    private void HoldPreviews(TimeSpan duration)
    {
        int generation = ++_settleGeneration;
        DisposePreviews();
        _settling = true;
        Motion.After(duration, () =>
        {
            if (generation != _settleGeneration)
                return;
            _settling = false;
            if (_previewsWanted)
                ShowPreviews();
        });
    }

    private void MoveRing(int index)
    {
        float x = FrameStripLayout.FrameX(Math.Max(0, index), _metrics);
        if (Motion.Enabled)
            Spring(_strip, "RingX", x, damping: .7f, periodMs: 48);
        else
            _strip.InsertScalar("RingX", x);
    }

    /// <summary>The glow flashes on a move and goes dark again. One pair of templates serves every step.</summary>
    private void Pulse(bool strong)
    {
        if (!_graphics.Profile.RingGlow || !Motion.Enabled || GlowStep <= 0)
            return;
        float from = strong ? .6f : 1.12f;
        _pulseScale.InsertKeyFrame(0, new Vector3(from, from, 1));
        _pulseScale.InsertKeyFrame(1, Vector3.One, Motion.EaseOut);
        _pulseScale.Duration = Motion.Transition(strong ? 300 : 240);
        _glow.StartAnimation("Scale", _pulseScale);
        _pulseOpacity.InsertKeyFrame(0, GlowStep);
        _pulseOpacity.InsertKeyFrame(1, GlowRest, Motion.EaseOut);
        _pulseOpacity.Duration = _pulseScale.Duration;
        _glow.StartAnimation("Opacity", _pulseOpacity);
    }

    // The scroll and the ring retarget the cached spring templates mid-flight (no new animation per step).
    private static void Spring(CompositionObject target, string property, float to, float damping, double periodMs) =>
        Motion.SpringScalar(target, property, to, damping, periodMs, respectCurve: false);

    // ---- Live previews ----

    /// <summary>Shows DWM previews in every frame on screen. Idempotent: existing previews are only re-placed.</summary>
    internal void ShowPreviews()
    {
        _previewsWanted = true;
        if (!LivePreviews || _settling)
            return;
        for (int index = 0; index < _frames.Count; index++)
        {
            var frame = _frames[index];
            float x = _scroll + FrameStripLayout.FrameX(index, _metrics);
            bool onScreen = x + _metrics.Width > 0 && x < _viewport.X;
            if (!onScreen || frame.Window.Minimized)
            {
                frame.Preview?.Dispose();
                frame.Preview = null;
                frame.BigIcon.Opacity = .9;
                continue;
            }
            frame.Preview ??= DwmThumbnail.Create(_window, frame.Window.Handle);
            if (frame.Preview is null)
                continue;
            double s = _rasterScale;
            var bounds = new RectInt32(
                (int)Math.Round((x + PreviewInset) * s),
                (int)Math.Round((_top + _metrics.Header) * s),
                (int)Math.Round((_metrics.Width - PreviewInset * 2) * s),
                (int)Math.Round((_metrics.Height - _metrics.Header - PreviewInset) * s));
            frame.Preview.Show(bounds, PreviewOpacity(index));
            frame.BigIcon.Opacity = 0;
        }
    }

    /// <summary>Removes every preview (the switcher is closing, or a frame is going away).</summary>
    internal void HidePreviews()
    {
        _previewsWanted = false;
        DisposePreviews();
    }

    private void DisposePreviews()
    {
        foreach (var frame in _frames)
        {
            frame.Preview?.Dispose();
            frame.Preview = null;
            frame.BigIcon.Opacity = .9;
        }
    }

    private byte PreviewOpacity(int index) => index == Focused ? (byte)255 : (byte)165;

    /// <summary>The focused frame is bright; the rest recede. Brush and opacity swaps only, no layout.</summary>
    private void UpdateEmphasis()
    {
        int focused = Focused;
        for (int index = 0; index < _frames.Count; index++)
        {
            var frame = _frames[index];
            bool selected = index == focused;
            frame.Element.BorderBrush = selected ? _edgeFocused : _edgeRest;
            if (frame.Element.Child is Grid grid && grid.Children[0] is FrameworkElement header)
                header.Opacity = selected ? 1 : .62;
            frame.Preview?.SetOpacity(PreviewOpacity(index));
        }
    }

    // ---- Frames ----

    private Frame CreateFrame(TaskWindow window)
    {
        var icon = new Image { Width = 18, Height = 18, Stretch = Stretch.Uniform, VerticalAlignment = VerticalAlignment.Center };
        var title = new TextBlock
        {
            Text = window.Title,
            FontSize = 13,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center,
        };
        var header = new Grid { ColumnSpacing = 8, Padding = new Thickness(12, 0, 12, 0) };
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        header.Children.Add(icon);
        Grid.SetColumn(title, 1);
        header.Children.Add(title);
        var bigIcon = new Image { Width = 72, Height = 72, Stretch = Stretch.Uniform, Opacity = .9, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
        var body = new Grid();
        body.Children.Add(header);
        body.Children.Add(bigIcon);
        var element = new Border
        {
            Background = _frameFill,
            BorderThickness = new Thickness(1),
            Child = body,
        };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(element, window.Title);
        var frame = new Frame(window, new Grid { Children = { element } }, element, icon, bigIcon);
        var fallback = new TextBlock(); // The caption already names the app; frames without an icon stay plain.
        _ = AppRing.LoadIconAsync(window.IconSource, icon, fallback, (int)Math.Ceiling(18 * _rasterScale));
        _ = AppRing.LoadIconAsync(window.IconSource, bigIcon, fallback, (int)Math.Ceiling(72 * _rasterScale));
        return frame;
    }

    private void Place(Frame frame, int index)
    {
        var element = frame.Element;
        frame.Host.Width = element.Width = _metrics.Width;
        frame.Host.Height = element.Height = _metrics.Height;
        element.CornerRadius = new CornerRadius(FrameRadius);
        element.CenterPoint = new Vector3(_metrics.Width / 2, _metrics.Height / 2, 0);
        Canvas.SetLeft(frame.Host, FrameStripLayout.FrameX(index, _metrics));
        Canvas.SetTop(frame.Host, _top);
        if (element.Child is Grid body && body.Children[0] is Grid header)
            header.Height = _metrics.Header;
        frame.BigIcon.Margin = new Thickness(0, _metrics.Header, 0, 0);
    }

    /// <summary>Every frame rides the row's scroll; the open spring lifts the whole row into place.</summary>
    private void Bind(Frame frame)
    {
        var translation = _graphics.Compositor.CreateExpressionAnimation("Vector3(strip.Scroll, (1 - strip.Open) * 30, 0)");
        translation.Target = "Translation";
        translation.SetReferenceParameter("strip", _strip);
        frame.Host.StartAnimation(translation);
    }

    private void BindDecor()
    {
        var compositor = _graphics.Compositor;
        var ring = compositor.CreateExpressionAnimation("Vector3(strip.Scroll + strip.RingX - pad, top - pad + (1 - strip.Open) * 30, 0)");
        ring.SetReferenceParameter("strip", _strip);
        ring.SetScalarParameter("pad", RingPadding + RingThickness);
        ring.SetScalarParameter("top", _top);
        _ringVisual.StartAnimation("Offset", ring);
        var opacity = compositor.CreateExpressionAnimation("Clamp(strip.Open, 0, 1)");
        opacity.SetReferenceParameter("strip", _strip);
        _ringVisual.StartAnimation("Opacity", opacity);

        var glow = compositor.CreateExpressionAnimation("Vector3(strip.Scroll + strip.RingX + halfWidth - glowHalfWidth, top + halfHeight - glowHalfHeight, 0)");
        glow.SetReferenceParameter("strip", _strip);
        glow.SetScalarParameter("halfWidth", _metrics.Width / 2);
        glow.SetScalarParameter("halfHeight", _metrics.Height / 2);
        glow.SetScalarParameter("glowHalfWidth", _glow.Size.X / 2);
        glow.SetScalarParameter("glowHalfHeight", _glow.Size.Y / 2);
        glow.SetScalarParameter("top", _top);
        _glow.StartAnimation("Offset", glow);
    }
}
