using System.Numerics;
using System.Runtime.CompilerServices;
using Helios.Library;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Input;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Mouse-first life for a game tile. Hover lifts and enlarges it, a soft highlight follows the pointer across the art,
/// the art shifts slightly against the pointer on Ultra (parallax), pressing gives a quick spring, and a rounded shadow
/// deepens under the tile. Keyboard and controller focus get the same lift. The pointer tracking runs as compositor
/// expressions, with no per-frame C# callbacks.
/// </summary>
internal sealed class TileEffects
{
    private const float HoverScale = 1.035f;
    private const float FocusScale = 1.06f;
    private const float PressScale = .965f;
    private static readonly ConditionalWeakTable<Button, TileEffects> ByButton = [];
    private static readonly List<WeakReference<TileEffects>> All = [];

    private readonly GraphicsEngine _graphics;
    private readonly FrameworkElement _root;
    private readonly Button _button;
    private readonly FrameworkElement _sheenHost;
    private readonly FrameworkElement _shadowHost;
    private readonly UIElement? _art;
    private readonly CompositionPropertySet _pointer;
    private SpriteVisual? _sheen;
    private LayerVisual? _shadow;
    private CompositionRoundedRectangleGeometry? _shadowShape;
    private DropShadow? _drop;
    private Visual? _artVisual;
    private bool _hover, _focus, _pressed;

    private TileEffects(GraphicsEngine graphics, FrameworkElement root, Button button, FrameworkElement sheenHost,
        FrameworkElement shadowHost, UIElement? art)
    {
        _graphics = graphics;
        _root = root;
        _button = button;
        _sheenHost = sheenHost;
        _shadowHost = shadowHost;
        _art = art;
        _pointer = ElementCompositionPreview.GetPointerPositionPropertySet(button);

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
        if (root.Children[0] is not FrameworkElement shadowHost || button.Content is not Grid content)
            return;
        var sheenHost = content.Children.OfType<Border>().FirstOrDefault(border => border.Name == "SheenHost");
        if (sheenHost is null)
            return;
        var art = content.Children.OfType<Image>().FirstOrDefault();
        var effects = new TileEffects(graphics, root, button, sheenHost, shadowHost, art);
        ByButton.Add(button, effects);
        lock (All)
        {
            All.RemoveAll(reference => !reference.TryGetTarget(out _));
            All.Add(new WeakReference<TileEffects>(effects));
        }
    }

    internal static TileEffects? For(Button button) => ByButton.TryGetValue(button, out var effects) ? effects : null;

    /// <summary>Re-applies every live tile after the graphics quality or accessibility settings change.</summary>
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
        _focus = focused;
        Update();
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
        if (_intent is null)
        {
            _intent = _button.DispatcherQueue.CreateTimer();
            _intent.Interval = TimeSpan.FromMilliseconds(260);
            _intent.IsRepeating = false;
            _intent.Tick += (_, _) =>
            {
                if (_hover)
                    HoverIntent?.Invoke(_button);
            };
        }
        _intent.Stop();
        _intent.Start();
    }

    /// <summary>Builds or tears down the optional effects for the current profile.</summary>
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
            ElementCompositionPreview.SetElementChildVisual(_sheenHost, _sheen);
        }
        else if (!profile.PointerLight && _sheen is not null)
        {
            ElementCompositionPreview.SetElementChildVisual(_sheenHost, null);
            _sheen.Dispose();
            _sheen = null;
        }

        if (profile.Shadows != ShadowMode.Off && _shadow is null)
        {
            _shadowShape = compositor.CreateRoundedRectangleGeometry();
            var shape = compositor.CreateShapeVisual();
            var fill = compositor.CreateSpriteShape(_shadowShape);
            fill.FillBrush = compositor.CreateColorBrush(global::Windows.UI.Color.FromArgb(255, 8, 9, 13));
            shape.Shapes.Add(fill);
            shape.RelativeSizeAdjustment = Vector2.One;
            _drop = compositor.CreateDropShadow();
            _drop.Color = global::Windows.UI.Color.FromArgb(255, 0, 0, 0);
            _drop.BlurRadius = 26;
            _drop.Offset = new Vector3(0, 12, 0);
            _shadow = compositor.CreateLayerVisual();
            _shadow.Shadow = _drop;
            _shadow.Children.InsertAtTop(shape);
            ElementCompositionPreview.SetElementChildVisual(_shadowHost, _shadow);
        }
        else if (profile.Shadows == ShadowMode.Off && _shadow is not null)
        {
            ElementCompositionPreview.SetElementChildVisual(_shadowHost, null);
            _shadow.Dispose();
            _shadow = null;
            _drop = null;
            _shadowShape = null;
        }

        if (!profile.Parallax && _artVisual is not null)
        {
            _artVisual.StopAnimation("Translation");
            _artVisual.Properties.InsertVector3("Translation", Vector3.Zero);
            _artVisual.Scale = Vector3.One;
        }
        Layout();
        Update(snap: true);
    }

    private void Layout()
    {
        float width = (float)_button.ActualWidth, height = (float)_button.ActualHeight;
        if (width <= 0 || height <= 0)
        {
            width = (float)_button.Width;
            height = (float)_button.Height;
        }
        if (double.IsNaN(width) || double.IsNaN(height) || width <= 0 || height <= 0)
            return;
        _root.CenterPoint = new Vector3(width / 2, height / 2, 0);
        if (_sheen is not null)
        {
            float size = Math.Max(width, height) * 1.25f;
            _sheen.Size = new Vector2(size, size);
        }
        if (_shadow is not null && _shadowShape is not null)
        {
            _shadow.Size = new Vector2(width, height);
            _shadowShape.Size = new Vector2(width - 10, height - 8);
            _shadowShape.Offset = new Vector2(5, 4);
            float radius = (float)_button.CornerRadius.TopLeft;
            _shadowShape.CornerRadius = new Vector2(radius, radius);
        }
        if (_artVisual is not null)
            _artVisual.CenterPoint = new Vector3((float)(_art as FrameworkElement)!.ActualWidth / 2, (float)(_art as FrameworkElement)!.ActualHeight / 2, 0);
    }

    private void Update(bool snap = false)
    {
        var profile = _graphics.Profile;
        bool raised = _hover || _focus;
        float scale = _pressed ? PressScale : _focus ? FocusScale : _hover ? HoverScale : 1;
        var lift = raised && !_pressed ? new Vector3(0, -5, 0) : Vector3.Zero;
        if (snap || !Motion.Enabled)
        {
            _root.Scale = new Vector3(scale, scale, 1);
            _root.Translation = lift;
        }
        else
        {
            // Presses are stiffer than hovers so a click feels immediate.
            Motion.SpringScale(_root, scale, damping: _pressed ? .8f : .58f, periodMs: _pressed ? 30 : 44);
            Motion.SpringTranslation(_root, lift);
        }

        if (_sheen is not null)
            Fade(_sheen, _hover ? 1 : 0, _hover ? 180 : 320, snap);

        if (_shadow is not null && _drop is not null)
        {
            float opacity = profile.Shadows == ShadowMode.Full ? (raised ? .8f : .38f) : raised ? .75f : 0;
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
                offset.InsertKeyFrame(1, new Vector3(0, raised ? 18 : 10, 0), Motion.EaseOut);
                offset.Duration = TimeSpan.FromMilliseconds(320);
                _drop.StartAnimation("Offset", offset);
                Motion.Scalar(_drop, "BlurRadius", raised ? 34 : 22, 320);
            }
        }

        if (profile.Parallax && _art is not null)
            UpdateParallax(_hover);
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
            var grow = compositor.CreateSpringVector3Animation();
            grow.FinalValue = new Vector3(1.08f, 1.08f, 1);
            grow.DampingRatio = .7f;
            grow.Period = TimeSpan.FromMilliseconds(50);
            _artVisual.StartAnimation("Scale", grow);
        }
        else
        {
            var home = compositor.CreateSpringVector3Animation();
            home.FinalValue = Vector3.Zero;
            home.DampingRatio = .75f;
            home.Period = TimeSpan.FromMilliseconds(50);
            _artVisual.StartAnimation("Translation", home);
            var shrink = compositor.CreateSpringVector3Animation();
            shrink.FinalValue = Vector3.One;
            shrink.DampingRatio = .75f;
            shrink.Period = TimeSpan.FromMilliseconds(50);
            _artVisual.StartAnimation("Scale", shrink);
        }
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
