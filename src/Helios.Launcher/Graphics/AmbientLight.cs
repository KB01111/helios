using System.Numerics;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using WinColor = Windows.UI.Color;
using Rgb = (byte R, byte G, byte B);

namespace Helios_Launcher.Graphics;

/// <summary>
/// An aurora of the focused game's colors behind the content: soft pools of light, some round and some drawn out into
/// ribbons, each drifting on its own slow Lissajous path while it turns, breathes and shimmers, plus a few shafts of
/// light falling from the top right. Pools are native radial gradients, which the compositor draws without a texture or
/// a mask, so even six screen-sized pools stay cheap at 240 Hz; the rays mask one shared color brush.
/// All motion comes from expression animations on the compositor that read one shared clock. The UI thread does no
/// per-frame work, so the aurora runs at the display's full refresh rate, and stopping the clock freezes it in place.
/// Every frequency is a whole number of cycles per clock period, so the clock wraps without a visible jump.
/// The aurora stands still on Performance, with Living background off, or with Windows animation effects off, and stops
/// whenever a game has the foreground.
/// </summary>
internal sealed partial class AmbientLight
{
    /// <summary>The clock's period in seconds. Each motion completes a whole number of cycles in it.</summary>
    private const float ClockPeriod = 3600;
    private const int MaxPools = 6;
    private const int MaxRays = 5;

    private readonly GraphicsEngine _graphics;
    private readonly ContainerVisual _poolLayer, _rayLayer;
    private readonly CompositionPropertySet _clock, _scene;
    private readonly List<Pool> _pools = [];
    private readonly List<Ray> _rays = [];
    private readonly CompositionColorBrush _rayColor;
    private CompositionSurfaceBrush? _rayShape;
    private CompositionMaskBrush? _rayMask;
    private Rgb[] _palette = [(255, 184, 107), (214, 120, 92), (120, 104, 220), (255, 184, 107), (214, 120, 92), (120, 104, 220)];
    private Vector2 _size;
    private bool _moving;
    /// <summary>Where the still aurora rests, and where the clock starts: an arbitrary, pleasing pose.</summary>
    private const float RestingTime = 431;

    internal AmbientLight(UIElement host, GraphicsEngine graphics)
    {
        _graphics = graphics;
        var compositor = graphics.Compositor;
        var root = compositor.CreateContainerVisual();
        root.RelativeSizeAdjustment = Vector2.One;
        _poolLayer = compositor.CreateContainerVisual();
        _poolLayer.RelativeSizeAdjustment = Vector2.One;
        _rayLayer = compositor.CreateContainerVisual();
        _rayLayer.RelativeSizeAdjustment = Vector2.One;
        root.Children.InsertAtTop(_poolLayer);
        root.Children.InsertAtTop(_rayLayer);

        _clock = compositor.CreatePropertySet();
        _clock.InsertScalar("T", RestingTime);
        _scene = compositor.CreatePropertySet();
        _scene.InsertScalar("W", 1);
        _scene.InsertScalar("H", 1);
        _scene.InsertScalar("B", 1);
        _rayColor = compositor.CreateColorBrush(Lift(_palette[0], .55));

        ElementCompositionPreview.SetElementChildVisual(host, root);
        if (host is FrameworkElement element)
            element.SizeChanged += (_, args) => Resize(new Vector2((float)args.NewSize.Width, (float)args.NewSize.Height));
        graphics.ProfileChanged += Rebuild;
        graphics.SuspendedChanged += Rebuild;
        graphics.Surfaces.DeviceReplaced += RetryRays;
        Rebuild();
    }

    /// <summary>
    /// Washes the aurora toward new colors, at least one. Pools take the colors in order and repeat them; the rays take
    /// the first color, lifted toward white so they read as light rather than paint.
    /// </summary>
    internal void SetPalette(IReadOnlyList<Rgb> colors)
    {
        if (colors.Count == 0)
            return;
        _palette = [.. Enumerable.Range(0, MaxPools).Select(index => colors[index % colors.Count])];
        foreach (var pool in _pools)
            pool.Tint(_palette[pool.Spec.ColorIndex]);
        Tint(_rayColor, Lift(_palette[0], .55), 1400);
    }

    private static WinColor Lift(Rgb color, double amount) => WinColor.FromArgb(255,
        (byte)(color.R + (255 - color.R) * amount), (byte)(color.G + (255 - color.G) * amount), (byte)(color.B + (255 - color.B) * amount));

    private static void Tint(CompositionObject brush, WinColor color, double durationMs)
    {
        if (!Motion.Enabled)
        {
            brush.StopAnimation("Color");
            switch (brush)
            {
                case CompositionColorBrush solid:
                    solid.Color = color;
                    break;
                case CompositionColorGradientStop stop:
                    stop.Color = color;
                    break;
            }
            return;
        }
        var animation = Motion.Compositor.CreateColorKeyFrameAnimation();
        animation.InterpolationColorSpace = CompositionColorSpace.Rgb;
        animation.InsertKeyFrame(1, color, Motion.EaseInOut);
        animation.Duration = TimeSpan.FromMilliseconds(durationMs);
        brush.StartAnimation("Color", animation);
    }

    private void Resize(Vector2 size)
    {
        if (size == _size)
            return;
        _size = size;
        _scene.InsertScalar("W", size.X);
        _scene.InsertScalar("H", size.Y);
        _scene.InsertScalar("B", Math.Max(size.X, size.Y));
        foreach (var pool in _pools)
            Place(pool);
        foreach (var ray in _rays)
            Place(ray);
    }

    /// <summary>Quality, preferences or the foreground changed: rebuild the sprites and start or stop the motion.</summary>
    private void Rebuild()
    {
        var profile = _graphics.Profile;
        bool suspended = _graphics.Suspended;
        int pools = Math.Min(profile.AuroraPools, MaxPools);
        int rays = suspended ? 0 : Math.Min(profile.LightRays, MaxRays);
        bool moving = profile.AmbientMotion && !suspended;

        StopClock();
        if (pools != _pools.Count || rays != _rays.Count)
            CreateSprites(pools, rays);
        _moving = moving;
        foreach (var pool in _pools)
            Animate(pool);
        foreach (var ray in _rays)
            Animate(ray);
        if (moving)
            StartClock();
    }

    private void RetryRays()
    {
        if (_rays.Count == 0 && !_graphics.Suspended && _graphics.Profile.LightRays > 0)
            Rebuild();
    }

    private void CreateSprites(int pools, int rays)
    {
        foreach (var pool in _pools)
            pool.Dispose();
        foreach (var ray in _rays)
            ray.Dispose();
        _pools.Clear();
        _rays.Clear();
        _poolLayer.Children.RemoveAll();
        _rayLayer.Children.RemoveAll();
        _rayMask?.Dispose();
        _rayMask = null;
        var compositor = _graphics.Compositor;
        try
        {
            // The ray shape is shared by every ray, and the surface behind it survives device loss.
            if (rays > 0)
                _rayShape ??= compositor.CreateSurfaceBrush(_graphics.Surfaces.Ray);
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidOperationException
            or ArgumentException or ObjectDisposedException)
        {
            rays = 0; // The native gradient pools do not need the ray surface.
        }
        for (int index = 0; index < pools; index++)
        {
            var spec = PoolSpecs[index];
            var pool = new Pool(spec, compositor, _palette[spec.ColorIndex]);
            Place(pool);
            _pools.Add(pool);
            _poolLayer.Children.InsertAtTop(pool.Visual);
        }

        if (rays > 0 && _rayShape is { } rayShape)
        {
            rayShape.Stretch = CompositionStretch.Fill;
            var mask = _rayMask = compositor.CreateMaskBrush();
            mask.Source = _rayColor;
            mask.Mask = rayShape;
            for (int index = 0; index < rays; index++)
            {
                var sprite = compositor.CreateSpriteVisual();
                sprite.Brush = mask;
                var ray = new Ray(RaySpecs[index], sprite);
                Place(ray);
                _rays.Add(ray);
                _rayLayer.Children.InsertAtTop(sprite);
            }
        }
    }

    // ---- Pools ----

    private void Place(Pool pool)
    {
        float span = Math.Max(_size.X, _size.Y);
        var size = new Vector2(span * pool.Spec.Width, span * pool.Spec.Height);
        pool.Visual.Size = size;
        pool.Visual.CenterPoint = new Vector3(size / 2, 0);
        if (!_moving)
            Pose(pool);
    }

    /// <summary>Sets the still pose: the same formulas the expressions use, at the clock's resting time.</summary>
    private void Pose(Pool pool)
    {
        var s = pool.Spec;
        float t = RestingTime;
        var size = pool.Visual.Size;
        pool.Visual.Offset = new Vector3(
            _size.X * (s.X + s.DriftX * MathF.Sin(t * W(s.KX) + s.P1)) - size.X / 2,
            _size.Y * (s.Y + s.DriftY * MathF.Sin(t * W(s.KY) + s.P2)) - size.Y / 2, 0);
        pool.Visual.Scale = new Vector3(1 + s.Breath * MathF.Sin(t * W(s.KS) + s.P3), 1 + s.Breath * MathF.Cos(t * W(s.KS2) + s.P4), 1);
        pool.Visual.RotationAngleInDegrees = s.Angle + s.Turn * MathF.Sin(t * W(s.KR) + s.P5);
        pool.Visual.Opacity = s.Opacity * (.74f + .26f * MathF.Sin(t * W(s.KO) + s.P6));
    }

    private void Animate(Pool pool)
    {
        var visual = pool.Visual;
        foreach (var property in new[] { "Offset", "Scale", "RotationAngleInDegrees", "Opacity" })
            visual.StopAnimation(property);
        Place(pool);
        if (!_moving)
        {
            Pose(pool);
            return;
        }
        var s = pool.Spec;
        Start(visual, "Offset",
            "Vector3(scene.W * (x + dx * Sin(clock.T * wx + p1)) - scene.B * hw, scene.H * (y + dy * Sin(clock.T * wy + p2)) - scene.B * hh, 0)",
            ("x", s.X), ("dx", s.DriftX), ("wx", W(s.KX)), ("p1", s.P1), ("y", s.Y), ("dy", s.DriftY), ("wy", W(s.KY)), ("p2", s.P2),
            ("hw", s.Width / 2), ("hh", s.Height / 2));
        Start(visual, "Scale",
            "Vector3(1 + b * Sin(clock.T * ws + p3), 1 + b * Cos(clock.T * ws2 + p4), 1)",
            ("b", s.Breath), ("ws", W(s.KS)), ("p3", s.P3), ("ws2", W(s.KS2)), ("p4", s.P4));
        Start(visual, "RotationAngleInDegrees", "a + r * Sin(clock.T * wr + p5)",
            ("a", s.Angle), ("r", s.Turn), ("wr", W(s.KR)), ("p5", s.P5));
        Start(visual, "Opacity", "o * (0.74 + 0.26 * Sin(clock.T * wo + p6))",
            ("o", s.Opacity), ("wo", W(s.KO)), ("p6", s.P6));
    }

    // ---- Rays ----

    private void Place(Ray ray)
    {
        var s = ray.Spec;
        var size = new Vector2(_size.X * s.Width, _size.Y * 1.45f);
        ray.Visual.Size = size;
        // Rotate around the top of the shaft, which sits just above the screen so it never shows a hard start.
        ray.Visual.CenterPoint = new Vector3(size.X / 2, 0, 0);
        ray.Visual.Offset = new Vector3(_size.X * s.X - size.X / 2, -_size.Y * .06f, 0);
    }

    private void Animate(Ray ray)
    {
        var visual = ray.Visual;
        visual.StopAnimation("RotationAngleInDegrees");
        visual.StopAnimation("Opacity");
        var s = ray.Spec;
        if (!_moving)
        {
            visual.RotationAngleInDegrees = s.Angle;
            visual.Opacity = s.Opacity * .7f;
            return;
        }
        Start(visual, "RotationAngleInDegrees", "a + r * Sin(clock.T * wr + p1)", ("a", s.Angle), ("r", s.Sway), ("wr", W(s.KR)), ("p1", s.P1));
        // Two shimmer frequencies beat against each other, so the shafts brighten and fade like light through moving haze.
        Start(visual, "Opacity", "o * Clamp(0.55 + 0.3 * Sin(clock.T * w1 + p2) + 0.15 * Sin(clock.T * w2 + p3), 0, 1)",
            ("o", s.Opacity), ("w1", W(s.KO)), ("p2", s.P2), ("w2", W(s.KO2)), ("p3", s.P3));
    }

    // ---- Clock and expressions ----

    /// <summary>Angular speed for k whole cycles per clock period.</summary>
    private static float W(int cycles) => 2 * MathF.PI * cycles / ClockPeriod;

    private void Start(Visual visual, string property, string expression, params (string Name, float Value)[] parameters)
    {
        var animation = _graphics.Compositor.CreateExpressionAnimation(expression);
        animation.SetReferenceParameter("clock", _clock);
        animation.SetReferenceParameter("scene", _scene);
        foreach (var (name, value) in parameters)
            animation.SetScalarParameter(name, value);
        visual.StartAnimation(property, animation);
    }

    private void StartClock()
    {
        var compositor = _graphics.Compositor;
        var run = compositor.CreateScalarKeyFrameAnimation();
        run.InsertKeyFrame(0, RestingTime);
        run.InsertKeyFrame(1, RestingTime + ClockPeriod, compositor.CreateLinearEasingFunction());
        run.Duration = TimeSpan.FromSeconds(ClockPeriod);
        run.IterationBehavior = AnimationIterationBehavior.Forever;
        _clock.StartAnimation("T", run);
    }

    private void StopClock()
    {
        _clock.StopAnimation("T");
        _clock.InsertScalar("T", RestingTime);
    }

    // ---- Layout ----

    /// <param name="X">Center across the screen, 0 to 1.</param>
    /// <param name="Y">Center down the screen, 0 to 1.</param>
    /// <param name="Width">Width as a share of the screen's longer side.</param>
    /// <param name="Height">Height as a share of the screen's longer side; much less than the width makes a ribbon.</param>
    private sealed record PoolSpec(int ColorIndex, float X, float Y, float DriftX, float DriftY, float Width, float Height,
        float Angle, float Turn, float Breath, float Opacity, int KX, int KY, int KS, int KS2, int KR, int KO,
        float P1, float P2, float P3, float P4, float P5, float P6);

    /// <param name="X">Where the shaft starts across the top, 0 to 1.</param>
    /// <param name="Width">Width as a share of the screen width.</param>
    /// <param name="Angle">Clockwise from straight down, so positive angles fall toward the left.</param>
    private sealed record RaySpec(float X, float Width, float Angle, float Sway, float Opacity, int KR, int KO, int KO2,
        float P1, float P2, float P3);

    // The primary pool glows from the bottom left and the secondary from the top right, as Helios's ambient light always
    // has; the rest are ribbons crossing the middle and the top. Periods run from about 20 to 70 seconds.
    private static readonly PoolSpec[] PoolSpecs =
    [
        new(0, .16f, .9f, .1f, .06f, .84f, .58f, -12, 8, .1f, .32f, 61, 83, 71, 97, 53, 113, .3f, 1.9f, .7f, 2.4f, 4.1f, .2f),
        new(1, .86f, .1f, .08f, .07f, .72f, .46f, 18, 10, .09f, .24f, 73, 59, 89, 67, 79, 131, 2.2f, .5f, 3.3f, 1.1f, .9f, 2.7f),
        new(2, .52f, .52f, .24f, .13f, .69f, .23f, -24, 14, .12f, .15f, 89, 101, 61, 79, 59, 149, 4.4f, 3.1f, 1.4f, .2f, 2.8f, 5.1f),
        new(3, .3f, .24f, .15f, .1f, .55f, .30f, 30, 12, .1f, .14f, 107, 67, 97, 113, 71, 167, 1.2f, 5.6f, 2.5f, 3.9f, .4f, 1.6f),
        new(4, .78f, .74f, .13f, .1f, .58f, .35f, -8, 10, .1f, .16f, 67, 113, 83, 59, 101, 137, 3.7f, 2.2f, 5.2f, .8f, 3.4f, 4.4f),
        new(5, .46f, .06f, .22f, .05f, .81f, .18f, 4, 6, .08f, .11f, 97, 79, 109, 89, 63, 157, 5.3f, 1.3f, .1f, 4.8f, 1.7f, 3.2f),
    ];

    private static readonly RaySpec[] RaySpecs =
    [
        new(.8f, .12f, 28, 2.6f, .26f, 67, 151, 223, .5f, 1.3f, 4.2f),
        new(.71f, .08f, 36, 3.2f, .2f, 83, 173, 241, 2.1f, 3.8f, .7f),
        new(.89f, .1f, 20, 2.2f, .22f, 59, 139, 197, 4.4f, .2f, 2.9f),
        new(.64f, .06f, 43, 3.6f, .16f, 97, 181, 263, 1.6f, 5.1f, 3.6f),
        new(.95f, .07f, 13, 2.4f, .17f, 73, 163, 211, 3.3f, 2.6f, 1.2f),
    ];

    /// <summary>
    /// One pool of light: a radial gradient whose alpha follows (1 - d²)^2.4, so it is full in the middle and eases to
    /// nothing at the edge without a visible rim. Retinting animates each stop's color and keeps its alpha.
    /// </summary>
    private sealed partial class Pool : IDisposable
    {
        private static readonly (float Offset, float Alpha)[] Falloff =
            [(0, 1), (.2f, .9f), (.4f, .66f), (.55f, .44f), (.7f, .2f), (.82f, .07f), (.92f, .015f), (1, 0)];

        private readonly CompositionRadialGradientBrush _brush;
        private readonly List<CompositionColorGradientStop> _stops = [];

        internal Pool(PoolSpec spec, Compositor compositor, Rgb color)
        {
            Spec = spec;
            _brush = compositor.CreateRadialGradientBrush();
            _brush.EllipseCenter = new Vector2(.5f);
            _brush.EllipseRadius = new Vector2(.5f);
            foreach (var (offset, alpha) in Falloff)
            {
                var stop = compositor.CreateColorGradientStop(offset, At(color, alpha));
                _stops.Add(stop);
                _brush.ColorStops.Add(stop);
            }
            Visual = compositor.CreateSpriteVisual();
            Visual.Brush = _brush;
        }

        internal PoolSpec Spec { get; }
        internal SpriteVisual Visual { get; }

        internal void Tint(Rgb color)
        {
            for (int index = 0; index < _stops.Count; index++)
                AmbientLight.Tint(_stops[index], At(color, Falloff[index].Alpha), 1400);
        }

        private static WinColor At(Rgb color, float alpha) => WinColor.FromArgb((byte)Math.Round(255 * alpha), color.R, color.G, color.B);

        public void Dispose()
        {
            Visual.Dispose();
            _brush.Dispose();
        }
    }

    private sealed partial class Ray(RaySpec spec, SpriteVisual visual) : IDisposable
    {
        internal RaySpec Spec { get; } = spec;
        internal SpriteVisual Visual { get; } = visual;
        public void Dispose() => Visual.Dispose();
    }
}
