using System.Numerics;
using System.Runtime.InteropServices.WindowsRuntime;
using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// The app switcher's ring. Every icon's position, size and brightness is a compositor expression of one shared
/// angle, so turning the ring is a single spring animation on the GPU: no per-frame work on the UI thread, and a
/// press during a turn simply retargets it. Opening, closing and switching are short one-shot animations; nothing
/// runs once the ring settles.
/// </summary>
internal sealed class AppRing : ISwitcherView
{
    private const float Radians = MathF.PI / 180f;
    private readonly GraphicsEngine _graphics;
    private readonly FrameworkElement _decorHost;
    private readonly Canvas _icons;
    private readonly CompositionPropertySet _ring;
    private readonly ContainerVisual _decor;
    private readonly ShapeVisual _trackVisual;
    private readonly CompositionEllipseGeometry _track;
    private readonly CompositionSpriteShape _trackShape;
    private readonly SpriteVisual _halo;
    private readonly CompositionColorGradientStop _haloInner;
    private readonly List<Item> _items = [];
    private Vector2 _center;
    private RingMetrics _metrics;
    private float _angle;
    private int _selected;
    private int _hovered = -1;

    private sealed class Item(FrameworkElement element, CompositionPropertySet properties, Border chip)
    {
        internal FrameworkElement Element { get; } = element;
        internal CompositionPropertySet Properties { get; } = properties;
        internal Border Chip { get; } = chip;

        /// <summary>Where the icon sits on the ring (degrees), or is heading after a reflow.</summary>
        internal float Theta { get; set; }
    }

    internal AppRing(GraphicsEngine graphics, FrameworkElement decorHost, Canvas icons)
    {
        _graphics = graphics;
        _decorHost = decorHost;
        _icons = icons;
        var compositor = graphics.Compositor;
        _ring = compositor.CreatePropertySet();
        _ring.InsertScalar("Angle", 0);
        _ring.InsertScalar("Radius", 200);
        _ring.InsertScalar("Open", 0);

        _decor = compositor.CreateContainerVisual();

        // The track: a faint circle that draws itself round when the ring opens.
        _track = compositor.CreateEllipseGeometry();
        _trackShape = compositor.CreateSpriteShape(_track);
        _trackShape.StrokeThickness = 2;
        _trackShape.StrokeBrush = compositor.CreateColorBrush(WinColor.FromArgb(0x38, 255, 255, 255));
        _trackVisual = compositor.CreateShapeVisual();
        _trackVisual.Shapes.Add(_trackShape);
        _decor.Children.InsertAtBottom(_trackVisual);

        // The halo marks the selection slot at the top of the ring and pulses on every move.
        var glow = compositor.CreateRadialGradientBrush();
        _haloInner = compositor.CreateColorGradientStop(0, WinColor.FromArgb(0x90, 255, 184, 107));
        glow.ColorStops.Add(_haloInner);
        glow.ColorStops.Add(compositor.CreateColorGradientStop(1, WinColor.FromArgb(0, 255, 184, 107)));
        _halo = compositor.CreateSpriteVisual();
        _halo.Brush = glow;
        _decor.Children.InsertAtTop(_halo);

        ElementCompositionPreview.SetElementChildVisual(decorHost, _decor);
    }

    /// <summary>Puts the ring's track and halo under the icons (the frames view shares the host).</summary>
    public void Attach() => ElementCompositionPreview.SetElementChildVisual(_decorHost, _decor);

    public int Count => _items.Count;
    public int Selected => _selected;

    /// <summary>The icon under the pointer, or -1. The pointer highlights in place; only keys, buttons and the wheel turn the ring.</summary>
    public int Hovered => _hovered;

    /// <summary>What the caption, preview and a commit refer to: the hovered icon, else the one at the top.</summary>
    public int Focused => _hovered >= 0 && _hovered < _items.Count ? _hovered : _selected;

    /// <summary>Lays the ring out for a screen and a number of apps.</summary>
    internal void Measure(Vector2 center, RingMetrics metrics)
    {
        _center = center;
        _metrics = metrics;
        _ring.InsertScalar("Radius", metrics.Radius);
        _track.Center = center;
        _track.Radius = new Vector2(metrics.Radius);
        _trackVisual.Size = center * 2;
        float halo = metrics.IconSize * 2.6f;
        _halo.Size = new Vector2(halo);
        _halo.CenterPoint = new Vector3(halo / 2, halo / 2, 0);
        _halo.Offset = new Vector3(center.X - halo / 2, center.Y - metrics.Radius - halo / 2, 0);
        foreach (var item in _items)
            Place(item);
    }

    public void SetAccent(WinColor accent)
    {
        _haloInner.Color = WinColor.FromArgb(0x90, accent.R, accent.G, accent.B);
        _trackShape.StrokeBrush = _graphics.Compositor.CreateColorBrush(WinColor.FromArgb(0x48, accent.R, accent.G, accent.B));
    }

    /// <summary>Builds the icons for a new set of windows. Icons arrive asynchronously and fade in as they decode.</summary>
    public void Populate(IReadOnlyList<TaskWindow> windows, int selected, double rasterScale)
    {
        Clear();
        float step = RingLayout.Step(windows.Count);
        for (int index = 0; index < windows.Count; index++)
        {
            var item = CreateItem(windows[index], rasterScale);
            item.Theta = index * step;
            item.Properties.InsertScalar("Theta", item.Theta);
            _items.Add(item);
            _icons.Children.Add(item.Element);
            Place(item);
            Bind(item);
        }
        _selected = RingLayout.Wrap(selected, windows.Count);
        _hovered = -1;
        _angle = _selected * step;
        _ring.InsertScalar("Angle", _angle);
        UpdateChips();
    }

    /// <summary>Removes every icon and releases its bitmap.</summary>
    public void Clear()
    {
        // Leaving the tree ends each icon's expressions; the property sets are released with them.
        foreach (var item in _items)
            item.Properties.Dispose();
        _items.Clear();
        _icons.Children.Clear();
    }

    // ---- Motion ----

    /// <summary>The ring winds in: icons burst out from the middle to their places and pop up one after another.</summary>
    public void AnimateOpen()
    {
        var profile = _graphics.Profile;
        _halo.IsVisible = profile.RingGlow;
        if (!Motion.Enabled)
        {
            _ring.InsertScalar("Open", 1);
            _track.TrimEnd = 1;
            foreach (var item in _items)
                item.Properties.InsertScalar("Pop", 1);
            return;
        }
        var compositor = _graphics.Compositor;
        _ring.InsertScalar("Open", 0);
        Spring(_ring, "Open", 1, damping: .64f, periodMs: 62);
        // Turn in from a little way back, so the ring visibly settles onto the selection.
        _ring.InsertScalar("Angle", _angle - 56);
        Spring(_ring, "Angle", _angle, damping: .78f, periodMs: 70);

        _track.TrimEnd = 0;
        _track.TrimOffset = .75f; // Start drawing from the top of the circle.
        var draw = compositor.CreateScalarKeyFrameAnimation();
        draw.InsertKeyFrame(1, 1, Motion.EaseOut);
        draw.Duration = TimeSpan.FromMilliseconds(520);
        _track.StartAnimation("TrimEnd", draw);

        for (int index = 0; index < _items.Count; index++)
        {
            var item = _items[index];
            item.Properties.InsertScalar("Pop", 0);
            // Pop from the selection outwards, alternating sides.
            int distance = Math.Min(RingLayout.Wrap(index - _selected, _items.Count), RingLayout.Wrap(_selected - index, _items.Count));
            var pop = compositor.CreateScalarKeyFrameAnimation();
            pop.InsertKeyFrame(1, 1, Motion.Overshoot);
            pop.Duration = TimeSpan.FromMilliseconds(420);
            pop.DelayTime = TimeSpan.FromMilliseconds(40 + distance * 34);
            pop.DelayBehavior = AnimationDelayBehavior.SetInitialValueBeforeDelay;
            item.Properties.StartAnimation("Pop", pop);
        }
        Pulse(strong: true);
    }

    /// <summary>
    /// Moves the selection one step; the ring springs round to bring it to the top. A pointer highlight hands over:
    /// the step starts from the icon the pointer was on.
    /// </summary>
    public void Move(int direction)
    {
        if (_items.Count < 2)
            return;
        int from = Focused;
        SetHover(-1);
        _selected = RingLayout.Wrap(from + direction, _items.Count);
        _angle = RingLayout.Target(_angle, _selected, _items.Count, direction);
        Turn();
        UpdateChips();
        Pulse(strong: false);
    }

    /// <summary>
    /// Highlights the icon under the pointer without turning the ring. Turning would slide a different icon under a
    /// still pointer, which would then claim the highlight, and so on: the ring would chase the mouse.
    /// </summary>
    public void SetHover(int index)
    {
        if (index >= _items.Count)
            index = -1;
        if (index == _hovered)
            return;
        _hovered = index;
        for (int position = 0; position < _items.Count; position++)
        {
            float target = position == index ? 1 : 0;
            if (Motion.Enabled)
                Motion.Scalar(_items[position].Properties, "Hover", target, target > 0 ? 160 : 220, Motion.EaseOut);
            else
                _items[position].Properties.InsertScalar("Hover", target);
        }
        UpdateChips();
    }

    /// <summary>Turns the ring the short way to bring an icon to the top, with the selection pulse.</summary>
    /// <returns>True when the ring turned; false when the icon was already at the top.</returns>
    public bool TurnTo(int index)
    {
        if (index < 0 || index >= _items.Count)
            return false;
        SetHover(-1);
        if (index == _selected)
        {
            UpdateChips();
            return false;
        }
        int forward = RingLayout.Wrap(index - _selected, _items.Count);
        int direction = forward <= _items.Count / 2 ? 1 : -1;
        _selected = index;
        _angle = RingLayout.Target(_angle, _selected, _items.Count, direction);
        Turn();
        UpdateChips();
        Pulse(strong: false);
        return true;
    }

    /// <summary>Zooms through the chosen app: it swells toward the viewer while the rest of the ring scatters outward.</summary>
    public void AnimateCommit(int chosen)
    {
        if (!Motion.Enabled || _items.Count == 0)
            return;
        Spring(_ring, "Open", 1.22f, damping: .9f, periodMs: 70);
        for (int index = 0; index < _items.Count; index++)
            Motion.Scalar(_items[index].Properties, "Pop", index == chosen ? 2.1f : 0, index == chosen ? 260 : 200, Motion.EaseIn);
        Motion.Scalar(_halo, "Opacity", 0, 160, Motion.EaseIn);
    }

    /// <summary>The ring folds back into the middle.</summary>
    public void AnimateCancel()
    {
        if (!Motion.Enabled)
            return;
        Spring(_ring, "Open", .55f, damping: 1, periodMs: 45);
        foreach (var item in _items)
            Motion.Scalar(item.Properties, "Pop", .6f, 180, Motion.EaseIn);
    }

    /// <summary>Shrinks an icon away and closes the gap around the ring.</summary>
    public void RemoveAt(int target, Action removed)
    {
        if (target < 0 || target >= _items.Count)
            return;
        var item = _items[target];
        SetHover(-1);
        void Finish()
        {
            int index = _items.IndexOf(item);
            if (index < 0)
                return;
            _items.RemoveAt(index);
            _icons.Children.Remove(item.Element);
            item.Properties.Dispose();
            if (_items.Count == 0)
            {
                removed();
                return;
            }
            float step = RingLayout.Step(_items.Count);
            for (int position = 0; position < _items.Count; position++)
            {
                var remaining = _items[position];
                remaining.Theta = position * step;
                if (Motion.Enabled)
                    Spring(remaining.Properties, "Theta", remaining.Theta, damping: .8f, periodMs: 60);
                else
                    remaining.Properties.InsertScalar("Theta", remaining.Theta);
            }
            _selected = RingLayout.Wrap(Math.Min(index, _items.Count - 1), _items.Count);
            // Stay on the current turn of the unwrapped angle, or the ring would whirl back to zero.
            _angle = RingLayout.Target(_angle, _selected, _items.Count, 1);
            Turn();
            UpdateChips();
            removed();
        }
        if (!Motion.Enabled)
        {
            Finish();
            return;
        }
        Motion.Scalar(item.Properties, "Pop", 0, 220, Motion.EaseIn);
        Motion.After(230, Finish);
    }

    private void Turn()
    {
        if (Motion.Enabled)
            Spring(_ring, "Angle", _angle, damping: .74f, periodMs: 52);
        else
            _ring.InsertScalar("Angle", _angle);
    }

    private void Pulse(bool strong)
    {
        if (!_graphics.Profile.RingGlow || !Motion.Enabled)
            return;
        var compositor = _graphics.Compositor;
        var scale = compositor.CreateVector3KeyFrameAnimation();
        scale.InsertKeyFrame(0, new Vector3(strong ? .4f : 1.28f, strong ? .4f : 1.28f, 1));
        scale.InsertKeyFrame(1, Vector3.One, Motion.EaseOut);
        scale.Duration = TimeSpan.FromMilliseconds(strong ? 620 : 360);
        _halo.StartAnimation("Scale", scale);
        var opacity = compositor.CreateScalarKeyFrameAnimation();
        opacity.InsertKeyFrame(0, 1);
        opacity.InsertKeyFrame(1, .72f, Motion.EaseOut);
        opacity.Duration = TimeSpan.FromMilliseconds(strong ? 620 : 360);
        _halo.StartAnimation("Opacity", opacity);
    }

    private static void Spring(CompositionObject target, string property, float to, float damping, double periodMs)
    {
        var spring = Motion.Compositor.CreateSpringScalarAnimation();
        spring.FinalValue = to;
        spring.DampingRatio = damping;
        spring.Period = TimeSpan.FromMilliseconds(periodMs);
        target.StartAnimation(property, spring);
    }

    // ---- Items ----

    private const string Translation = "Translation", Scale = "Scale", OpacityAnimation = "Opacity";

    private Item CreateItem(TaskWindow window, double rasterScale)
    {
        float size = _metrics.IconSize;
        var chip = new Border
        {
            Width = size,
            Height = size,
            CornerRadius = new CornerRadius(size * .28),
            Background = new SolidColorBrush(WinColor.FromArgb(0xD0, 30, 34, 46)),
            BorderBrush = new SolidColorBrush(WinColor.FromArgb(0x30, 255, 255, 255)),
            BorderThickness = new Thickness(1.5),
        };
        var content = new Grid();
        string initials = string.Concat(window.Title.Split(' ', StringSplitOptions.RemoveEmptyEntries).Take(2).Select(part => part[0])).ToUpperInvariant();
        var fallback = new TextBlock
        {
            Text = initials,
            FontSize = size * .32,
            FontWeight = Microsoft.UI.Text.FontWeights.Bold,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Opacity = .85,
        };
        var image = new Image { Width = size * .62, Height = size * .62, Stretch = Stretch.Uniform, Opacity = 0 };
        content.Children.Add(fallback);
        content.Children.Add(image);
        chip.Child = content;
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(chip, window.Title);

        var properties = _graphics.Compositor.CreatePropertySet();
        properties.InsertScalar("Theta", 0);
        properties.InsertScalar("Pop", 1);
        properties.InsertScalar("Hover", 0);
        _ = LoadIconAsync(window.IconSource, image, fallback, (int)Math.Ceiling(size * .62 * Math.Max(1, rasterScale)));
        return new Item(chip, properties, chip);
    }

    internal static async Task LoadIconAsync(string? source, Image image, TextBlock fallback, int pixels)
    {
        var icon = await ShellIcons.GetAsync(source, Math.Clamp(pixels, 32, 256));
        if (icon is null || image.XamlRoot is null)
            return;
        var bitmap = new WriteableBitmap(icon.Width, icon.Height);
        using (var stream = bitmap.PixelBuffer.AsStream())
            await stream.WriteAsync(icon.Bgra);
        bitmap.Invalidate();
        image.Source = bitmap;
        fallback.Visibility = Visibility.Collapsed;
        if (Motion.Enabled)
            Motion.Enter(image, Vector3.Zero, 220, fromScale: .7f);
        image.Opacity = 1;
    }

    private void Place(Item item)
    {
        float size = _metrics.IconSize;
        item.Element.Width = size;
        item.Element.Height = size;
        Canvas.SetLeft(item.Element, _center.X - size / 2);
        Canvas.SetTop(item.Element, _center.Y - size / 2);
        item.Element.CenterPoint = new Vector3(size / 2, size / 2, 0);
        if (item.Chip.Child is Grid grid)
            foreach (var child in grid.Children.OfType<Image>())
                child.CenterPoint = new Vector3((float)(size * .31), (float)(size * .31), 0);
    }

    /// <summary>
    /// Position, scale and opacity follow the ring angle through expressions. The emphasis curve is the one in
    /// <see cref="RingLayout.Emphasis"/>, so the tests describe what is drawn.
    /// </summary>
    private void Bind(Item item)
    {
        var compositor = _graphics.Compositor;
        // Constants go in as parameters, never formatted into the text: the expression parser wants invariant numbers.
        const string Phase = "((item.Theta - ring.Angle) * radians)";
        const string Emphasis = "Pow((Cos(" + Phase + ") + 1) * 0.5, falloff)";

        var translation = compositor.CreateExpressionAnimation(
            "Vector3(ring.Radius * ring.Open * Sin(" + Phase + "), -ring.Radius * ring.Open * Cos(" + Phase + "), 0)");
        translation.Target = Translation;
        Reference(translation, item);
        item.Element.StartAnimation(translation);

        var scale = compositor.CreateExpressionAnimation(
            "Vector3(1, 1, 0) * ((minScale + scaleRange * " + Emphasis + ") * item.Pop * (1 + 0.16 * item.Hover)) + Vector3(0, 0, 1)");
        scale.Target = Scale;
        Reference(scale, item);
        item.Element.StartAnimation(scale);

        var opacity = compositor.CreateExpressionAnimation(
            "Clamp((Max(minOpacity + opacityRange * " + Emphasis + ", item.Hover)) * Min(item.Pop, 1) * Clamp(ring.Open * 1.6, 0, 1), 0, 1)");
        opacity.Target = OpacityAnimation;
        Reference(opacity, item);
        item.Element.StartAnimation(opacity);
    }

    private void Reference(ExpressionAnimation animation, Item item)
    {
        animation.SetReferenceParameter("ring", _ring);
        animation.SetReferenceParameter("item", item.Properties);
        animation.SetScalarParameter("radians", Radians);
        animation.SetScalarParameter("falloff", RingLayout.Falloff);
        animation.SetScalarParameter("minScale", RingLayout.MinScale);
        animation.SetScalarParameter("scaleRange", RingLayout.MaxScale - RingLayout.MinScale);
        animation.SetScalarParameter("minOpacity", RingLayout.MinOpacity);
        animation.SetScalarParameter("opacityRange", 1 - RingLayout.MinOpacity);
    }

    /// <summary>The selected icon gets the accent edge; layout-free, so it costs a brush swap.</summary>
    private void UpdateChips()
    {
        var accent = AppResources.Find<SolidColorBrush>("HeliosAccent");
        int focused = Focused;
        for (int index = 0; index < _items.Count; index++)
        {
            bool selected = index == focused;
            var chip = _items[index].Chip;
            chip.BorderBrush = selected && accent is not null ? accent : new SolidColorBrush(WinColor.FromArgb(0x30, 255, 255, 255));
            chip.BorderThickness = new Thickness(selected ? 2.5 : 1.5);
            // Draw the selection above its neighbors while they overlap during a turn.
            Canvas.SetZIndex(_items[index].Element, selected ? 100 : 0);
        }
    }

    /// <summary>
    /// The icon under a point in the stage, or -1. Uses where each icon is going rather than the in-flight frame, so a
    /// click during a turn lands on what the player aimed at.
    /// </summary>
    public int ItemAt(Vector2 point)
    {
        float best = float.MaxValue;
        int found = -1;
        for (int index = 0; index < _items.Count; index++)
        {
            float theta = _items[index].Theta;
            float phase = (theta - _angle) * Radians;
            var position = _center + new Vector2(_metrics.Radius * MathF.Sin(phase), -_metrics.Radius * MathF.Cos(phase));
            float reach = _metrics.IconSize * RingLayout.ScaleAt(theta - _angle) * .62f;
            float distance = Vector2.Distance(point, position);
            if (distance <= reach && distance < best)
            {
                best = distance;
                found = index;
            }
        }
        return found;
    }
}
