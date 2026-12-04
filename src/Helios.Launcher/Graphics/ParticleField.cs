using System.Numerics;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Slowly rising motes of light behind the dashboard (sparse and faint: Blue Space dust, not snow), in three depth layers: large, faint, out-of-focus bokeh in front,
/// small bright glints far away. The shapes are drawn once with Win2D; every particle is a sprite that masks one shared
/// color brush, so retinting the whole field to the focused game's color is a single compositor animation. Each mote
/// rises, sways and twinkles on its own looping keyframes, with no per-frame work on the UI thread. The field stops
/// and releases its visuals whenever a game has the foreground, Animation effects are off, or the profile has none.
/// </summary>
internal sealed class ParticleField
{
    private readonly GraphicsEngine _graphics;
    private readonly ContainerVisual _root;
    private readonly CompositionColorBrush _color, _glintColor;
    private CompositionMaskBrush? _bokeh, _glint;
    private Vector2 _size;
    private int _count;
    private int _seed = 7;

    internal ParticleField(FrameworkElement host, GraphicsEngine graphics)
    {
        _graphics = graphics;
        var compositor = graphics.Compositor;
        _root = compositor.CreateContainerVisual();
        _root.RelativeSizeAdjustment = Vector2.One;
        _color = compositor.CreateColorBrush(WinColor.FromArgb(255, 196, 214, 255));
        _glintColor = compositor.CreateColorBrush(WinColor.FromArgb(255, 196, 214, 255));
        ElementCompositionPreview.SetElementChildVisual(host, _root);
        host.SizeChanged += (_, args) =>
        {
            var size = new Vector2((float)args.NewSize.Width, (float)args.NewSize.Height);
            // Rebuild only for real layout changes; small jitters keep the running field.
            if (Math.Abs(size.X - _size.X) < 24 && Math.Abs(size.Y - _size.Y) < 24)
                return;
            _size = size;
            Rebuild(force: true);
        };
        graphics.ProfileChanged += () => Rebuild(force: false);
        graphics.SuspendedChanged += () => Rebuild(force: false);
    }

    /// <summary>
    /// Retints the field, usually toward the aurora's colors: the near bokeh take the first color and the far glints
    /// the second, so the field has depth in color as well as in size.
    /// </summary>
    internal void SetColors((byte R, byte G, byte B) near, (byte R, byte G, byte B) far)
    {
        Tint(_color, near);
        Tint(_glintColor, far);
    }

    private void Tint(CompositionColorBrush brush, (byte R, byte G, byte B) color)
    {
        // Lift the color toward white so motes read as light rather than paint.
        var target = WinColor.FromArgb(255, Lift(color.R), Lift(color.G), Lift(color.B));
        if (!Motion.Enabled)
        {
            brush.StopAnimation("Color");
            brush.Color = target;
            return;
        }
        var animation = _graphics.Compositor.CreateColorKeyFrameAnimation();
        animation.InsertKeyFrame(1, target, Motion.EaseInOut);
        animation.Duration = TimeSpan.FromMilliseconds(1200);
        brush.StartAnimation("Color", animation);

        static byte Lift(byte value) => (byte)(value + (255 - value) * .3);
    }

    private void Rebuild(bool force)
    {
        int count = _graphics.Suspended || _size.X < 1 || _size.Y < 1 ? 0 : _graphics.Profile.Particles;
        if (!force && count == _count)
            return;
        _count = count;
        foreach (var child in _root.Children.ToArray())
        {
            _root.Children.Remove(child);
            child.Dispose();
        }
        if (count == 0)
            return;

        var compositor = _graphics.Compositor;
        try
        {
            _bokeh ??= Mask(_graphics.Surfaces.Bokeh, _color);
            _glint ??= Mask(_graphics.Surfaces.Glint, _glintColor);
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidOperationException
            or ArgumentException or ObjectDisposedException)
        {
            _count = 0; // No usable GPU device right now; the rest of the dashboard does not need the field.
            return;
        }
        var random = new Random(_seed++);
        for (int index = 0; index < count; index++)
        {
            // Depth: 0 is near (big, soft, faint, fast), 2 is far (tiny, bright, slow).
            int depth = index % 3;
            float size = depth switch
            {
                0 => Range(random, 70, 150),
                1 => Range(random, 26, 60),
                _ => Range(random, 8, 18),
            };
            // Faint and slow: distant dust in deep space, never something that pulls the eye off the work.
            float opacity = depth switch
            {
                0 => Range(random, .04f, .09f),
                1 => Range(random, .09f, .18f),
                _ => Range(random, .2f, .42f),
            };
            double rise = depth switch
            {
                0 => Range(random, 48, 66),
                1 => Range(random, 66, 92),
                _ => Range(random, 100, 150),
            };
            var sprite = compositor.CreateSpriteVisual();
            sprite.Brush = depth == 2 ? _glint : _bokeh;
            sprite.Size = new Vector2(size, size);
            sprite.Opacity = opacity;
            float x = Range(random, -size / 2, _size.X - size / 2);
            Animate(sprite, x, size, opacity, rise, random);
            _root.Children.InsertAtTop(sprite);
        }
    }

    private void Animate(SpriteVisual sprite, float x, float size, float opacity, double riseSeconds, Random random)
    {
        var compositor = _graphics.Compositor;
        float top = -size, bottom = _size.Y + size;
        // Start somewhere along the path so the field is already full on the first frame.
        float phase = (float)random.NextDouble();
        float start = bottom + (top - bottom) * phase;

        // Rise from the start point to the top, wrap to the bottom while off screen, then climb back to the start.
        var climb = compositor.CreateScalarKeyFrameAnimation();
        float wrap = Math.Clamp(1 - phase, .001f, .998f);
        climb.InsertKeyFrame(0, start);
        climb.InsertKeyFrame(wrap, top, compositor.CreateLinearEasingFunction());
        climb.InsertKeyFrame(wrap + .001f, bottom, compositor.CreateStepEasingFunction());
        climb.InsertKeyFrame(1, start, compositor.CreateLinearEasingFunction());
        climb.Duration = TimeSpan.FromSeconds(riseSeconds);
        climb.IterationBehavior = AnimationIterationBehavior.Forever;
        sprite.Offset = new Vector3(x, start, 0);
        sprite.StartAnimation("Offset.Y", climb);

        // A slow sideways sway, like dust in warm air.
        float sway = Range(random, 8, 24) * (random.Next(2) == 0 ? -1 : 1);
        var drift = compositor.CreateScalarKeyFrameAnimation();
        drift.InsertKeyFrame(0, x);
        drift.InsertKeyFrame(.5f, x + sway, Motion.EaseInOut);
        drift.InsertKeyFrame(1, x, Motion.EaseInOut);
        drift.Duration = TimeSpan.FromSeconds(Range(random, 14, 26));
        drift.IterationBehavior = AnimationIterationBehavior.Forever;
        sprite.StartAnimation("Offset.X", drift);

        // A slow, shallow twinkle: down to about two thirds of the mote's brightness.
        var twinkle = compositor.CreateScalarKeyFrameAnimation();
        twinkle.InsertKeyFrame(0, opacity);
        twinkle.InsertKeyFrame(.5f, opacity * .65f, Motion.EaseInOut);
        twinkle.InsertKeyFrame(1, opacity, Motion.EaseInOut);
        twinkle.Duration = TimeSpan.FromSeconds(Range(random, 6, 12));
        twinkle.DelayTime = TimeSpan.FromSeconds(Range(random, 0, 3));
        twinkle.IterationBehavior = AnimationIterationBehavior.Forever;
        sprite.StartAnimation("Opacity", twinkle);
    }

    private CompositionMaskBrush Mask(CompositionDrawingSurface surface, CompositionColorBrush color)
    {
        var compositor = _graphics.Compositor;
        var shape = compositor.CreateSurfaceBrush(surface);
        shape.Stretch = CompositionStretch.Fill;
        var mask = compositor.CreateMaskBrush();
        mask.Source = color;
        mask.Mask = shape;
        return mask;
    }

    private static float Range(Random random, float min, float max) => min + (float)random.NextDouble() * (max - min);
    private static double Range(Random random, double min, double max) => min + random.NextDouble() * (max - min);
}
