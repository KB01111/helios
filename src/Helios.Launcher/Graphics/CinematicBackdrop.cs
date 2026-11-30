using System.Numerics;
using Microsoft.Graphics.Canvas.Effects;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher.Graphics;

/// <summary>
/// The ambient game-art background: two composition layers that crossfade, each a GPU effect chain
/// (Gaussian blur into a saturation color matrix) over a decoded image surface, finished with a radial vignette.
/// Blur strength is an animatable effect property, so changing screens eases the focus instead of popping.
/// With a living background, the whole picture also breathes: a very slow zoom whose anchor wanders across the
/// frame, so the art pans gently like a console's dynamic theme. It stops whenever a game has the foreground.
/// </summary>
internal sealed class CinematicBackdrop
{
    private const float SettleScale = 1.07f;
    private readonly GraphicsEngine _graphics;
    private readonly ContainerVisual _root;
    private readonly Layer _a, _b;
    private readonly SpriteVisual _vignette;
    private Layer _front;
    private CompositionEffectFactory? _gradedFactory, _blurFactory;
    private string? _path;
    private float _opacity = .55f;
    private float _blur;
    private Vector2 _size;
    private bool _living;

    internal CinematicBackdrop(UIElement host, GraphicsEngine graphics)
    {
        _graphics = graphics;
        var compositor = graphics.Compositor;
        _root = compositor.CreateContainerVisual();
        _a = new Layer(compositor.CreateSpriteVisual());
        _b = new Layer(compositor.CreateSpriteVisual());
        _front = _a;
        foreach (var layer in new[] { _a, _b })
        {
            layer.Visual.RelativeSizeAdjustment = Vector2.One;
            layer.Visual.Opacity = 0;
            _root.Children.InsertAtTop(layer.Visual);
        }

        // Darkened corners pull the eye toward the hero and the shelf; drawn as a gradient, so it costs almost nothing.
        var vignette = compositor.CreateRadialGradientBrush();
        vignette.EllipseCenter = new Vector2(.5f, .45f);
        vignette.EllipseRadius = new Vector2(.75f, .8f);
        vignette.ColorStops.Add(compositor.CreateColorGradientStop(.55f, global::Windows.UI.Color.FromArgb(0, 13, 15, 21)));
        vignette.ColorStops.Add(compositor.CreateColorGradientStop(1, global::Windows.UI.Color.FromArgb(0xB0, 13, 15, 21)));
        _vignette = compositor.CreateSpriteVisual();
        _vignette.Brush = vignette;
        _vignette.RelativeSizeAdjustment = Vector2.One;
        _root.Children.InsertAtTop(_vignette);

        ElementCompositionPreview.SetElementChildVisual(host, _root);
        if (host is FrameworkElement element)
            element.SizeChanged += (_, args) => Resize(args.NewSize);
        graphics.ProfileChanged += Rebuild;
        graphics.SuspendedChanged += SuspendChanged;
        Rebuild();
    }

    private void UpdateLiving(bool restart = false)
    {
        bool living = _graphics.Profile.LivingBackground && !_graphics.Suspended && _size.X > 0;
        if (living == _living && !restart)
            return;
        _living = living;
        _root.StopAnimation("Scale");
        _root.StopAnimation("CenterPoint");
        _root.Scale = Vector3.One;
        _root.CenterPoint = new Vector3(_size / 2, 0);
        if (!living)
            return;
        var compositor = _graphics.Compositor;
        var zoom = compositor.CreateVector3KeyFrameAnimation();
        zoom.InsertKeyFrame(0, Vector3.One);
        zoom.InsertKeyFrame(1, new Vector3(1.075f, 1.075f, 1), Motion.EaseInOut);
        zoom.Duration = TimeSpan.FromSeconds(26);
        zoom.IterationBehavior = AnimationIterationBehavior.Forever;
        zoom.Direction = AnimationDirection.Alternate;
        _root.StartAnimation("Scale", zoom);
        // A different period for the anchor keeps the motion from ever looking like a loop.
        var pan = compositor.CreateVector3KeyFrameAnimation();
        pan.InsertKeyFrame(0, new Vector3(_size.X * .3f, _size.Y * .42f, 0));
        pan.InsertKeyFrame(.5f, new Vector3(_size.X * .7f, _size.Y * .55f, 0), Motion.EaseInOut);
        pan.InsertKeyFrame(1, new Vector3(_size.X * .3f, _size.Y * .42f, 0), Motion.EaseInOut);
        pan.Duration = TimeSpan.FromSeconds(41);
        pan.IterationBehavior = AnimationIterationBehavior.Forever;
        _root.StartAnimation("CenterPoint", pan);
    }

    /// <summary>How strongly the art shows through, from the Home layout.</summary>
    internal void SetOpacity(float opacity)
    {
        _opacity = opacity;
        if (_front.HasImage)
            Fade(_front.Visual, opacity, 450);
    }

    /// <summary>Eases the blur to a new strength, for example sharper art on a game's details page.</summary>
    internal void SetBlur(float amount)
    {
        if (Math.Abs(amount - _blur) < .01f)
            return;
        _blur = amount;
        foreach (var layer in new[] { _a, _b })
        {
            if (layer.Effect is not { } brush || !layer.Blurred)
                continue;
            if (Motion.Enabled)
                Motion.Scalar(brush, "Blur.BlurAmount", amount, 600, Motion.EaseInOut);
            else
                brush.Properties.InsertScalar("Blur.BlurAmount", amount);
        }
    }

    /// <summary>Crossfades to a new picture, or to nothing. The new art settles from a slight zoom.</summary>
    internal void Show(string? path)
    {
        if (path == _path)
            return;
        _path = path;
        var incoming = _front == _a ? _b : _a;
        var outgoing = _front;
        _front = incoming;
        Fade(outgoing.Visual, 0, 520);
        incoming.Load(path, this);
    }

    private void Reveal(Layer layer)
    {
        if (layer != _front)
            return; // A newer picture was requested while this one decoded.
        var visual = layer.Visual;
        visual.CenterPoint = new Vector3(_size / 2, 0);
        if (Motion.Enabled)
        {
            visual.Scale = new Vector3(SettleScale, SettleScale, 1);
            var settle = _graphics.Compositor.CreateVector3KeyFrameAnimation();
            settle.InsertKeyFrame(1, Vector3.One, Motion.EaseOut);
            settle.Duration = TimeSpan.FromMilliseconds(1400);
            visual.StartAnimation("Scale", settle);
        }
        else
        {
            visual.Scale = Vector3.One;
        }
        Fade(visual, _opacity, 520);
    }

    private static void Fade(Visual visual, float to, double durationMs)
    {
        if (!Motion.Enabled)
        {
            visual.StopAnimation("Opacity");
            visual.Opacity = to;
            return;
        }
        Motion.Scalar(visual, "Opacity", to, durationMs, Motion.EaseInOut);
    }

    private void Resize(global::Windows.Foundation.Size size)
    {
        _size = new Vector2((float)size.Width, (float)size.Height);
        _root.Size = _size;
        foreach (var layer in new[] { _a, _b })
            layer.Visual.CenterPoint = new Vector3(_size / 2, 0);
        UpdateLiving(restart: true);
    }

    /// <summary>Quality changed: rebuild the effect chain and reload the current art into it.</summary>
    private void Rebuild()
    {
        var profile = _graphics.Profile;
        _vignette.IsVisible = profile.Vignette;
        _gradedFactory = null;
        _blurFactory = null;
        foreach (var layer in new[] { _a, _b })
            layer.Rewire(this);
        UpdateLiving();
    }

    private void SuspendChanged()
    {
        // While a game runs, drop the decoded surfaces so the GPU memory goes back to the game.
        foreach (var layer in new[] { _a, _b })
        {
            if (_graphics.Suspended)
                layer.Release();
            else if (layer == _front)
                layer.Load(_path, this, reveal: false);
        }
        UpdateLiving();
    }

    /// <summary>The brush for a picture at the current quality: blur and grade, grade only, or the plain picture.</summary>
    private CompositionBrush BrushFor(CompositionSurfaceBrush picture, out CompositionEffectBrush? effect, out bool blurred)
    {
        var profile = _graphics.Profile;
        var compositor = _graphics.Compositor;
        blurred = profile.Blur;
        effect = null;
        if (profile.Blur)
        {
            _blurFactory ??= compositor.CreateEffectFactory(new ColorMatrixEffect
            {
                Name = "Grade",
                ColorMatrix = Saturate(profile.Saturation),
                Source = new GaussianBlurEffect
                {
                    Name = "Blur",
                    BlurAmount = _blur,
                    BorderMode = EffectBorderMode.Hard, // Keep the edges opaque instead of fading to transparent.
                    Optimization = EffectOptimization.Balanced,
                    Source = new CompositionEffectSourceParameter("Art"),
                },
            }, ["Blur.BlurAmount"]);
            effect = _blurFactory.CreateBrush();
        }
        else if (Math.Abs(profile.Saturation - 1) > .001f)
        {
            _gradedFactory ??= compositor.CreateEffectFactory(new ColorMatrixEffect
            {
                Name = "Grade",
                ColorMatrix = Saturate(profile.Saturation),
                Source = new CompositionEffectSourceParameter("Art"),
            });
            effect = _gradedFactory.CreateBrush();
        }
        if (effect is null)
            return picture;
        effect.SetSourceParameter("Art", picture);
        if (blurred)
            effect.Properties.InsertScalar("Blur.BlurAmount", _blur);
        return effect;
    }

    /// <summary>
    /// A saturation matrix around Rec. 709 luminance. Unlike the D2D saturation effect (0 to 1), it can also
    /// boost color above the original, which is what the color grade wants.
    /// </summary>
    private static Matrix5x4 Saturate(float s)
    {
        const float r = .2126f, g = .7152f, b = .0722f;
        float t = 1 - s;
        return new Matrix5x4
        {
            M11 = r * t + s, M12 = r * t, M13 = r * t,
            M21 = g * t, M22 = g * t + s, M23 = g * t,
            M31 = b * t, M32 = b * t, M33 = b * t + s,
            M44 = 1,
        };
    }

    private sealed class Layer(SpriteVisual visual)
    {
        private LoadedImageSurface? _surface;
        private CompositionSurfaceBrush? _picture;
        private int _generation;

        internal SpriteVisual Visual { get; } = visual;
        internal CompositionEffectBrush? Effect { get; private set; }
        internal bool Blurred { get; private set; }
        internal bool HasImage => _surface is not null;

        internal void Load(string? path, CinematicBackdrop owner, bool reveal = true)
        {
            int generation = ++_generation;
            Release();
            if (path is null || !Uri.TryCreate(path, UriKind.Absolute, out var uri) || !uri.IsFile || uri.IsUnc || !File.Exists(path))
                return;
            // Decode at a size that covers the screen; the blur hides any softness.
            _surface = LoadedImageSurface.StartLoadFromUri(uri, new global::Windows.Foundation.Size(1600, 1600));
            _picture = owner._graphics.Compositor.CreateSurfaceBrush(_surface);
            _picture.Stretch = CompositionStretch.UniformToFill;
            _picture.HorizontalAlignmentRatio = .5f;
            _picture.VerticalAlignmentRatio = .3f;
            Wire(owner);
            _surface.LoadCompleted += (_, args) =>
            {
                if (generation != _generation)
                    return;
                if (args.Status != LoadedImageSourceLoadStatus.Success)
                {
                    Release();
                    return;
                }
                if (reveal)
                {
                    owner.Reveal(this);
                }
                else if (this == owner._front)
                {
                    Visual.Scale = Vector3.One;
                    Visual.Opacity = owner._opacity;
                }
            };
        }

        internal void Rewire(CinematicBackdrop owner)
        {
            if (_picture is not null)
                Wire(owner);
        }

        private void Wire(CinematicBackdrop owner)
        {
            var previous = Effect;
            Visual.Brush = owner.BrushFor(_picture!, out var effect, out bool blurred);
            Effect = effect;
            Blurred = blurred;
            previous?.Dispose();
        }

        internal void Release()
        {
            Visual.StopAnimation("Opacity");
            Visual.StopAnimation("Scale");
            Visual.Brush = null;
            Effect?.Dispose();
            Effect = null;
            _picture?.Dispose();
            _picture = null;
            _surface?.Dispose();
            _surface = null;
            Visual.Opacity = 0;
        }
    }
}
