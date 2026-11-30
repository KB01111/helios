using System.Numerics;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Two soft pools of colored light behind the content, tinted by the focused game's art. Color changes are
/// compositor animations, so moving through a shelf washes the screen in each game's color without UI-thread work.
/// On Ultra the pools drift slowly while Helios is in front; the drift stops whenever a game has the foreground.
/// </summary>
internal sealed class AmbientLight
{
    private readonly GraphicsEngine _graphics;
    private readonly CompositionRadialGradientBrush _primary, _secondary;
    private readonly CompositionColorGradientStop _primaryStop, _secondaryStop;
    private bool _drifting;

    internal AmbientLight(UIElement host, GraphicsEngine graphics)
    {
        _graphics = graphics;
        var compositor = graphics.Compositor;
        var root = compositor.CreateContainerVisual();
        root.RelativeSizeAdjustment = Vector2.One;

        (_primary, _primaryStop) = Pool(compositor, new Vector2(.12f, .95f), new Vector2(.75f, .85f));
        (_secondary, _secondaryStop) = Pool(compositor, new Vector2(.92f, .05f), new Vector2(.55f, .6f));
        foreach (var brush in new[] { _primary, _secondary })
        {
            var sprite = compositor.CreateSpriteVisual();
            sprite.Brush = brush;
            sprite.RelativeSizeAdjustment = Vector2.One;
            root.Children.InsertAtTop(sprite);
        }

        ElementCompositionPreview.SetElementChildVisual(host, root);
        if (host is FrameworkElement element)
            element.SizeChanged += (_, args) => root.Size = new Vector2((float)args.NewSize.Width, (float)args.NewSize.Height);
        graphics.ProfileChanged += UpdateDrift;
        graphics.SuspendedChanged += UpdateDrift;
        UpdateDrift();
    }

    /// <summary>Washes the light toward a new color.</summary>
    internal void SetColor((byte R, byte G, byte B) color)
    {
        var secondary = Helios.Library.ArtworkPalette.Glow(((byte)(color.R * .7), (byte)(color.G * .8), (byte)Math.Min(255, color.B * 1.1 + 20)));
        Tint(_primaryStop, WinColor.FromArgb(0x5C, color.R, color.G, color.B));
        Tint(_secondaryStop, WinColor.FromArgb(0x30, secondary.R, secondary.G, secondary.B));
    }

    private static void Tint(CompositionColorGradientStop stop, WinColor color)
    {
        if (!Motion.Enabled)
        {
            stop.Color = color;
            return;
        }
        var animation = Motion.Compositor.CreateColorKeyFrameAnimation();
        animation.InterpolationColorSpace = CompositionColorSpace.Rgb;
        animation.InsertKeyFrame(1, color, Motion.EaseInOut);
        animation.Duration = TimeSpan.FromMilliseconds(900);
        stop.StartAnimation("Color", animation);
    }

    private void UpdateDrift()
    {
        bool drift = _graphics.Profile.AmbientMotion && !_graphics.Suspended;
        if (drift == _drifting)
            return;
        _drifting = drift;
        if (!drift)
        {
            _primary.StopAnimation("EllipseCenter");
            _secondary.StopAnimation("EllipseCenter");
            return;
        }
        Drift(_primary, new Vector2(.12f, .95f), new Vector2(.3f, .8f), 19);
        Drift(_secondary, new Vector2(.92f, .05f), new Vector2(.75f, .2f), 23);
    }

    private static void Drift(CompositionRadialGradientBrush brush, Vector2 from, Vector2 to, double seconds)
    {
        var animation = Motion.Compositor.CreateVector2KeyFrameAnimation();
        animation.InsertKeyFrame(0, from);
        animation.InsertKeyFrame(1, to, Motion.EaseInOut);
        animation.Duration = TimeSpan.FromSeconds(seconds);
        animation.IterationBehavior = AnimationIterationBehavior.Forever;
        animation.Direction = AnimationDirection.Alternate;
        brush.StartAnimation("EllipseCenter", animation);
    }

    private static (CompositionRadialGradientBrush, CompositionColorGradientStop) Pool(Compositor compositor, Vector2 center, Vector2 radius)
    {
        var brush = compositor.CreateRadialGradientBrush();
        brush.EllipseCenter = center;
        brush.EllipseRadius = radius;
        var inner = compositor.CreateColorGradientStop(0, WinColor.FromArgb(0x40, 255, 184, 107));
        brush.ColorStops.Add(inner);
        brush.ColorStops.Add(compositor.CreateColorGradientStop(1, WinColor.FromArgb(0, 13, 15, 21)));
        return (brush, inner);
    }
}
