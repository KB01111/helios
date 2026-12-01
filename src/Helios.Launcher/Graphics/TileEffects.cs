using System.Numerics;
using System.Runtime.CompilerServices;
using Helios.Library;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Input;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Console-grade life for a game tile. Hover lifts it, focus lifts it further and wraps it in a breathing ring of light
/// (drawn once with Win2D and stretched as a nine-grid), a band of light sweeps across the art as focus lands, a soft
/// highlight follows the pointer, the art shifts against the pointer on Ultra (parallax), presses spring, and a rounded
/// shadow deepens underneath. Everything runs on the compositor with no per-frame C# callbacks.
/// </summary>
internal sealed class TileEffects
{
    private const float HoverScale = 1.035f;
    private const float PressScale = .965f;
    private const float FocusLift = 6;
    private const float RingLandingScale = 1.06f;
    private static readonly ConditionalWeakTable<Button, TileEffects> ByButton = [];
    private static readonly List<WeakReference<TileEffects>> All = [];

    /// <summary>The focus ring's color: near white, warmed by the theme accent.</summary>
    internal static WinColor RingColor { get; set; } = WinColor.FromArgb(255, 255, 240, 226);

    private readonly GraphicsEngine _graphics;
    private readonly FrameworkElement _root;
    private readonly Button _button;
    private readonly FrameworkElement _overHost;
    private readonly FrameworkElement _underHost;
    private readonly UIElement? _art;
    private readonly UIElement? _caption;
    private readonly CompositionPropertySet _pointer;
    private readonly ContainerVisual _under, _over;
    private readonly CompositionRoundedRectangleGeometry _clipShape;
    private SpriteVisual? _sheen;
    private SpriteVisual? _sweep;
    private ContainerVisual? _ringHost;
    private SpriteVisual? _ring;
    private (float Radius, WinColor Color) _ringKey;
    private LayerVisual? _shadow;
    private CompositionRoundedRectangleGeometry? _shadowShape;
    private DropShadow? _drop;
    private Visual? _artVisual;
    private bool _hover, _focus, _pressed, _breathing;
    private int _focusGeneration;

    private TileEffects(GraphicsEngine graphics, FrameworkElement root, Button button, FrameworkElement overHost,
        FrameworkElement underHost, UIElement? art, UIElement? caption)
    {
        _graphics = graphics;
        _root = root;
        _button = button;
        _overHost = overHost;
        _underHost = underHost;
        _art = art;
        _caption = caption;
        _pointer = ElementCompositionPreview.GetPointerPositionPropertySet(button);

        var compositor = graphics.Compositor;
        // Under the tile (not clipped): shadow and focus ring. Over the art (clipped to the corners): sheen and sweep.
        _under = compositor.CreateContainerVisual();
        ElementCompositionPreview.SetElementChildVisual(underHost, _under);
        _over = compositor.CreateContainerVisual();
        _clipShape = compositor.CreateRoundedRectangleGeometry();
        _over.Clip = compositor.CreateGeometricClip(_clipShape);
        ElementCompositionPreview.SetElementChildVisual(overHost, _over);

        button.PointerEntered += (_, _) => SetHover(true);
        button.PointerExited += (_, _) => { _pressed = false; SetHover(false); };
        button.PointerCanceled += (_, _) => { _pressed = false; SetHover(false); };
        // Button handles presses itself, so listen to handled events too.
        button.AddHandler(UIElement.PointerPressedEvent, new PointerEventHandler((_, _) => SetPressed(true)), true);
        button.AddHandler(UIElement.PointerReleasedEvent, new PointerEventHandler((_, _) => SetPressed(false)), true);
        button.AddHandler(UIElement.PointerCaptureLostEvent, new PointerEventHandler((_, _) => SetPressed(false)), true);
        button.SizeChanged += (_, _) => Layout();
        Apply();
    }

    /// <summary>Raised when the pointer has rested on a tile long enough to mean it (hover intent).</summary>
    internal static event Action<Button>? HoverIntent;

    /// <summary>Wires a tile from the GameTile template once; recycled tiles keep their effects.</summary>
    internal static void Attach(GraphicsEngine graphics, Grid root)
    {
        if (root.Children.Count < 2 || root.Children[1] is not Button button || ByButton.TryGetValue(button, out _))
            return;
        if (root.Children[0] is not FrameworkElement underHost || button.Content is not Grid content)
            return;
        var overHost = content.Children.OfType<Border>().FirstOrDefault(border => border.Name == "SheenHost");
        if (overHost is null)
            return;
        var art = content.Children.OfType<Image>().FirstOrDefault();
        var caption = content.Children.OfType<Grid>().FirstOrDefault(grid => grid.Name == "Caption");
        var effects = new TileEffects(graphics, root, button, overHost, underHost, art, caption);
        ByButton.Add(button, effects);
        lock (All)
        {
            All.RemoveAll(reference => !reference.TryGetTarget(out _));
            All.Add(new WeakReference<TileEffects>(effects));
        }
    }

    internal static TileEffects? For(Button button) => ByButton.TryGetValue(button, out var effects) ? effects : null;

    /// <summary>
    /// Room a focused tile needs past its edges: the focus scale and lift, plus, for the glow style, the ring's outset
    /// at its largest as focus arrives. The accent border is drawn inside the tile, so it needs no ring room.
    /// </summary>
    internal static Thickness FocusInsets(double width, double height, float focusScale, bool glow)
    {
        double outset = glow ? SurfaceFactory.RingOutset : 0;
        double scale = focusScale * (glow ? RingLandingScale : 1);
        double horizontal = Math.Ceiling((width / 2 + outset) * scale - width / 2);
        double vertical = Math.Ceiling((height / 2 + outset) * scale - height / 2);
        return new Thickness(horizontal, vertical + FocusLift, horizontal, vertical);
    }

    /// <summary>Re-applies every live tile after the graphics quality, preferences or foreground state change.</summary>
    internal static void ApplyAll()
    {
        lock (All)
        {
            foreach (var reference in All)
                if (reference.TryGetTarget(out var effects))
                    effects.Apply();
        }
    }

    internal void SetFocus(bool focused)
    {
        if (focused == _focus)
            return;
        _focus = focused;
        _focusGeneration++;
        Update();
        if (focused)
            Sweep();
    }

    private void SetHover(bool hover)
    {
        if (hover == _hover)
            return;
        _hover = hover;
        Update();
        if (hover)
            QueueHoverIntent();
        else
            _intent?.Stop();
    }

    private void SetPressed(bool pressed)
    {
        if (pressed == _pressed)
            return;
        _pressed = pressed;
        Update();
    }

    private Microsoft.UI.Dispatching.DispatcherQueueTimer? _intent;

    private void QueueHoverIntent()
    {
        if (!_graphics.Preferences.HoverFeature)
            return;
        if (_intent is null)
        {
            _intent = _button.DispatcherQueue.CreateTimer();
            _intent.Interval = TimeSpan.FromMilliseconds(260);
            _intent.IsRepeating = false;
            _intent.Tick += (_, _) =>
            {
                if (_hover && _graphics.Preferences.HoverFeature)
                    HoverIntent?.Invoke(_button);
            };
        }
        _intent.Stop();
        _intent.Start();
    }

    private bool UsesGlow => _graphics.Preferences.Focus == FocusStyle.Glow;

    /// <summary>Builds or tears down the optional effects for the current profile and preferences.</summary>
    private void Apply()
    {
        var profile = _graphics.Profile;
        var compositor = _graphics.Compositor;

        if (profile.PointerLight && _sheen is null)
        {
            _sheen = compositor.CreateSpriteVisual();
            _sheen.Brush = _graphics.SheenBrush;
            _sheen.Opacity = 0;
            var follow = compositor.CreateExpressionAnimation(
                "Vector3(pointer.Position.X - this.Target.Size.X / 2, pointer.Position.Y - this.Target.Size.Y / 2, 0)");
            follow.SetReferenceParameter("pointer", _pointer);
            _sheen.StartAnimation("Offset", follow);
            _over.Children.InsertAtBottom(_sheen);
        }
        else if (!profile.PointerLight && _sheen is not null)
        {
            _over.Children.Remove(_sheen);
            _sheen.Dispose();
            _sheen = null;
        }

        if (!profile.LightSweep && _sweep is not null)
        {
            _over.Children.Remove(_sweep);
            _sweep.Dispose();
            _sweep = null;
        }

        if (profile.Shadows != ShadowMode.Off && _shadow is null)
        {
            _shadowShape = compositor.CreateRoundedRectangleGeometry();
            var shape = compositor.CreateShapeVisual();
            var fill = compositor.CreateSpriteShape(_shadowShape);
            fill.FillBrush = compositor.CreateColorBrush(WinColor.FromArgb(255, 8, 9, 13));
            shape.Shapes.Add(fill);
            shape.RelativeSizeAdjustment = Vector2.One;
            _drop = compositor.CreateDropShadow();
            _drop.Color = WinColor.FromArgb(255, 0, 0, 0);
            _drop.BlurRadius = 26;
            _drop.Offset = new Vector3(0, 12, 0);
            _shadow = compositor.CreateLayerVisual();
            _shadow.Shadow = _drop;
            _shadow.Children.InsertAtTop(shape);
            _under.Children.InsertAtBottom(_shadow);
        }
        else if (profile.Shadows == ShadowMode.Off && _shadow is not null)
        {
            _under.Children.Remove(_shadow);
            _shadow.Dispose();
            _shadow = null;
            _drop = null;
            _shadowShape = null;
        }

        if (!UsesGlow && _ringHost is not null)
            RemoveRing();

        if (!profile.Parallax && _artVisual is not null)
        {
            _artVisual.StopAnimation("Translation");
            _artVisual.Properties.InsertVector3("Translation", Vector3.Zero);
            _artVisual.StopAnimation("Scale");
            _artVisual.Scale = Vector3.One;
        }
        Layout();
        Update(snap: true);
    }

    private void RemoveRing()
    {
        if (_ringHost is null)
            return;
        _under.Children.Remove(_ringHost);
        _ringHost.Dispose();
        _ring?.Dispose();
        _ringHost = null;
        _ring = null;
        _breathing = false;
    }

    /// <summary>Creates the ring for the tile's current corners and the theme's ring color, or rebuilds it after a change.</summary>
    private bool EnsureRing()
    {
        float radius = (float)_button.CornerRadius.TopLeft;
        var key = (radius, RingColor);
        if (_ringHost is not null && key == _ringKey)
            return true;
        RemoveRing();
        try
        {
            var compositor = _graphics.Compositor;
            _ring = compositor.CreateSpriteVisual();
            _ring.Brush = _graphics.Surfaces.FocusRing(radius, RingColor);
            _ringHost = compositor.CreateContainerVisual();
            _ringHost.Opacity = 0;
            _ringHost.Children.InsertAtTop(_ring);
            _under.Children.InsertAtTop(_ringHost);
            _ringKey = key;
            Layout();
            return true;
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidOperationException
            or ArgumentException or ObjectDisposedException)
        {
            // No usable GPU device right now: the accent border stands in for the ring.
            RemoveRing();
            return false;
        }
    }

    private void Layout()
    {
        float width = (float)_button.ActualWidth, height = (float)_button.ActualHeight;
        if (width <= 0 || height <= 0)
        {
            width = (float)_button.Width;
            height = (float)_button.Height;
        }
        if (float.IsNaN(width) || float.IsNaN(height) || width <= 0 || height <= 0)
            return;
        var size = new Vector2(width, height);
        _root.CenterPoint = new Vector3(width / 2, height / 2, 0);
        float radius = (float)_button.CornerRadius.TopLeft;
        _under.Size = size;
        _over.Size = size;
        _clipShape.Size = size;
        _clipShape.CornerRadius = new Vector2(radius, radius);
        if (_sheen is not null)
        {
            float side = Math.Max(width, height) * 1.25f;
            _sheen.Size = new Vector2(side, side);
        }
        if (_sweep is not null)
        {
            _sweep.Size = new Vector2(width * .42f, height * 1.8f);
            _sweep.CenterPoint = new Vector3(_sweep.Size / 2, 0);
        }
        if (_ring is not null && _ringHost is not null)
        {
            float outset = SurfaceFactory.RingOutset;
            _ring.Offset = new Vector3(-outset, -outset, 0);
            _ring.Size = new Vector2(width + outset * 2, height + outset * 2);
            _ringHost.Size = size;
            _ringHost.CenterPoint = new Vector3(width / 2, height / 2, 0);
        }
        if (_shadow is not null && _shadowShape is not null)
        {
            _shadow.Size = size;
            _shadowShape.Size = new Vector2(width - 10, height - 8);
            _shadowShape.Offset = new Vector2(5, 4);
            _shadowShape.CornerRadius = new Vector2(radius, radius);
        }
        if (_artVisual is not null && _art is FrameworkElement art)
            _artVisual.CenterPoint = new Vector3((float)art.ActualWidth / 2, (float)art.ActualHeight / 2, 0);
    }

    private void Update(bool snap = false)
    {
        var profile = _graphics.Profile;
        var preferences = _graphics.Preferences;
        bool raised = _hover || _focus;
        float scale = _pressed ? PressScale : _focus ? preferences.FocusScale : _hover ? HoverScale : 1;
        var lift = raised && !_pressed ? new Vector3(0, _focus ? -FocusLift : -4, 0) : Vector3.Zero;
        if (snap || !Motion.Enabled)
        {
            _root.Scale = new Vector3(scale, scale, 1);
            _root.Translation = lift;
        }
        else
        {
            // Presses are stiffer than hovers so a click feels immediate.
            Motion.SpringScale(_root, scale, damping: _pressed ? .8f : .6f, periodMs: _pressed ? 30 : 46);
            Motion.SpringTranslation(_root, lift);
        }

        UpdateFocusMark(snap);

        if (_caption is not null)
        {
            float shown = preferences.Labels == TileLabels.Always || raised ? 1 : 0;
            if (snap)
                _caption.Opacity = shown;
            else
                Motion.Fade(_caption, shown, raised ? 220 : 320);
        }

        if (_sheen is not null)
            Fade(_sheen, _hover ? 1 : 0, _hover ? 180 : 320, snap);

        if (_shadow is not null && _drop is not null)
        {
            float opacity = profile.Shadows == ShadowMode.Full ? (raised ? .85f : .38f) : raised ? .8f : 0;
            Fade(_drop, opacity, 260, snap, "Opacity");
            if (profile.Shadows == ShadowMode.Full || raised)
                _shadow.IsVisible = true;
            else if (snap || !Motion.Enabled)
                _shadow.IsVisible = false;
            else // Selective: stop rendering the blur once it has faded out.
                Motion.After(300, () =>
                {
                    if (_shadow is not null && !_hover && !_focus)
                        _shadow.IsVisible = false;
                });
            if (Motion.Enabled && !snap)
            {
                var offset = Motion.Compositor.CreateVector3KeyFrameAnimation();
                offset.InsertKeyFrame(1, new Vector3(0, _focus ? 22 : raised ? 18 : 10, 0), Motion.EaseOut);
                offset.Duration = Motion.Ms(320);
                _drop.StartAnimation("Offset", offset);
                Motion.Scalar(_drop, "BlurRadius", _focus ? 40 : raised ? 34 : 22, 320);
            }
        }

        if (profile.Parallax && _art is not null)
            UpdateParallax(_hover);
    }

    /// <summary>The glow ring (or the accent border) for keyboard and controller focus.</summary>
    private void UpdateFocusMark(bool snap)
    {
        bool glow = UsesGlow && (_focus || _ringHost is not null) && EnsureRing();
        _button.BorderThickness = new Thickness(_focus && !glow ? 3 : 0);
        if (_ringHost is null || _ring is null)
            return;

        bool animate = Motion.Enabled && !snap && !_graphics.Suspended;
        if (_focus)
        {
            _ringHost.IsVisible = true;
            if (animate)
            {
                Motion.Scalar(_ringHost, "Opacity", 1, 200);
                // The ring lands slightly large and tightens onto the tile.
                var tighten = _graphics.Compositor.CreateVector3KeyFrameAnimation();
                tighten.InsertKeyFrame(0, new Vector3(RingLandingScale, RingLandingScale, 1));
                tighten.InsertKeyFrame(1, Vector3.One, Motion.EaseOutExpo);
                tighten.Duration = Motion.Ms(420);
                _ringHost.StartAnimation("Scale", tighten);
            }
            else
            {
                _ringHost.StopAnimation("Opacity");
                _ringHost.Opacity = 1;
            }
            Breathe(Motion.Enabled && !_graphics.Suspended);
            return;
        }

        int generation = _focusGeneration;
        if (animate)
        {
            Motion.Scalar(_ringHost, "Opacity", 0, 180);
            Motion.After(220, () =>
            {
                if (generation == _focusGeneration && !_focus && _ringHost is not null)
                {
                    _ringHost.IsVisible = false;
                    Breathe(false);
                }
            });
        }
        else
        {
            _ringHost.StopAnimation("Opacity");
            _ringHost.Opacity = 0;
            _ringHost.IsVisible = false;
            Breathe(false);
        }
    }

    /// <summary>A slow pulse while focused, like a console's selection light. Stops when unfocused or suspended.</summary>
    private void Breathe(bool on)
    {
        if (_ring is null || on == _breathing)
            return;
        _breathing = on;
        if (!on)
        {
            _ring.StopAnimation("Opacity");
            _ring.Opacity = 1;
            return;
        }
        var pulse = _graphics.Compositor.CreateScalarKeyFrameAnimation();
        pulse.InsertKeyFrame(0, 1);
        pulse.InsertKeyFrame(.5f, .5f, Motion.EaseInOut);
        pulse.InsertKeyFrame(1, 1, Motion.EaseInOut);
        pulse.Duration = TimeSpan.FromMilliseconds(2400);
        pulse.IterationBehavior = AnimationIterationBehavior.Forever;
        _ring.StartAnimation("Opacity", pulse);
    }

    /// <summary>A diagonal band of light crosses the art once when focus lands.</summary>
    private void Sweep()
    {
        if (!_graphics.Profile.LightSweep || !Motion.Enabled || _graphics.Suspended)
            return;
        var compositor = _graphics.Compositor;
        if (_sweep is null)
        {
            var band = compositor.CreateLinearGradientBrush();
            band.StartPoint = new Vector2(0, .5f);
            band.EndPoint = new Vector2(1, .5f);
            band.ColorStops.Add(compositor.CreateColorGradientStop(0, WinColor.FromArgb(0, 255, 255, 255)));
            band.ColorStops.Add(compositor.CreateColorGradientStop(.5f, WinColor.FromArgb(0x40, 255, 255, 255)));
            band.ColorStops.Add(compositor.CreateColorGradientStop(1, WinColor.FromArgb(0, 255, 255, 255)));
            _sweep = compositor.CreateSpriteVisual();
            _sweep.Brush = band;
            _sweep.RotationAngleInDegrees = 20;
            _sweep.IsVisible = false;
            _over.Children.InsertAtTop(_sweep);
            Layout();
        }
        float width = _over.Size.X, height = _over.Size.Y;
        if (width <= 0)
            return;
        _sweep.IsVisible = true;
        var pass = compositor.CreateVector3KeyFrameAnimation();
        pass.InsertKeyFrame(0, new Vector3(-_sweep.Size.X * 1.4f, -height * .4f, 0));
        pass.InsertKeyFrame(1, new Vector3(width + _sweep.Size.X * .4f, -height * .4f, 0), Motion.EaseInOut);
        pass.Duration = Motion.Ms(820);
        pass.DelayTime = Motion.Ms(90);
        pass.DelayBehavior = AnimationDelayBehavior.SetInitialValueBeforeDelay;
        _sweep.StartAnimation("Offset", pass);
        int generation = _focusGeneration;
        Motion.After(960, () =>
        {
            if (_sweep is not null && generation == _focusGeneration)
                _sweep.IsVisible = false;
        });
    }

    private void UpdateParallax(bool hover)
    {
        if (_art is null)
            return;
        if (_artVisual is null)
        {
            ElementCompositionPreview.SetIsTranslationEnabled(_art, true);
            _artVisual = ElementCompositionPreview.GetElementVisual(_art);
            Layout();
        }
        var compositor = _graphics.Compositor;
        if (hover)
        {
            var drift = compositor.CreateExpressionAnimation(
                "Vector3((pointer.Position.X - width / 2) * -0.035, (pointer.Position.Y - height / 2) * -0.035, 0)");
            drift.SetReferenceParameter("pointer", _pointer);
            drift.SetScalarParameter("width", (float)_button.ActualWidth);
            drift.SetScalarParameter("height", (float)_button.ActualHeight);
            _artVisual.StartAnimation("Translation", drift);
            _artVisual.StartAnimation("Scale", Spring(new Vector3(1.08f, 1.08f, 1), .7f));
        }
        else
        {
            _artVisual.StartAnimation("Translation", Spring(Vector3.Zero, .75f));
            _artVisual.StartAnimation("Scale", Spring(Vector3.One, .75f));
        }
    }

    private SpringVector3NaturalMotionAnimation Spring(Vector3 to, float damping)
    {
        var spring = _graphics.Compositor.CreateSpringVector3Animation();
        spring.FinalValue = to;
        spring.DampingRatio = damping;
        spring.Period = Motion.Ms(50);
        return spring;
    }

    private static void Fade(CompositionObject target, float to, double durationMs, bool snap, string property = "Opacity")
    {
        if (snap || !Motion.Enabled)
        {
            target.StopAnimation(property);
            if (target is Visual visual)
                visual.Opacity = to;
            else if (target is DropShadow shadow)
                shadow.Opacity = to;
            return;
        }
        Motion.Scalar(target, property, to, durationMs, Motion.EaseOut);
    }
}
