using System.Numerics;
using Helios.Library;
using Microsoft.Graphics.Canvas.Effects;
using Microsoft.Graphics.Display;
using Microsoft.UI.Composition;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Keeps Helios's blacks black in HDR. Windows shows SDR apps in HDR through the piecewise sRGB curve, which lifts every
/// dark tone compared with the gamma 2.2 of an SDR display, so a dark interface turns gray. While a window's display is
/// in HDR, its pixels are remapped with <see cref="HdrSettings.CorrectBlackLevel"/>, so text, tiles, art and the
/// background show the shadows they were designed with. Nothing is drawn in SDR or when turned off in Settings.
/// <para>
/// An opaque window (the dashboard) gets one layer on top that samples what is behind it. A see-through window (the
/// overlay and the app switcher, over a game) cannot use that: the copy would stack on every semi-transparent pixel
/// and darken the dim. There the content is rendered into a surface, corrected, and shown instead of the original,
/// whose own output is hidden; input still goes to the original XAML.
/// </para>
/// </summary>
internal sealed class HdrBlackLevel
{
    private readonly Compositor _compositor;
    private readonly SpriteVisual _layer;
    private readonly DisplayInformation? _display;
    private readonly FrameworkElement? _content;
    private readonly Visual? _hider;
    private CompositionVisualSurface? _surface;
    private CompositionEffectBrush? _brush;
    private bool _enabled = true;

    private HdrBlackLevel(UIElement host, Compositor compositor, Microsoft.UI.WindowId window, FrameworkElement? content, UIElement? hider)
    {
        _compositor = compositor;
        _content = content;
        _hider = hider is null ? null : ElementCompositionPreview.GetElementVisual(hider);
        _layer = compositor.CreateSpriteVisual();
        _layer.RelativeSizeAdjustment = Vector2.One;
        _layer.IsVisible = false;
        ElementCompositionPreview.SetElementChildVisual(host, _layer);
        if (content is not null)
            content.SizeChanged += (_, _) => SizeSurface();
        try
        {
            _display = DisplayInformation.CreateForWindowId(window);
            var queue = DispatcherQueue.GetForCurrentThread();
            // HDR can be switched in Windows Settings, with Win+Alt+B, or by moving the window to another display.
            _display.AdvancedColorInfoChanged += (_, _) => queue.TryEnqueue(Update);
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or ArgumentException)
        {
            _display = null; // No display information: stay out of the way.
        }
        Update();
    }

    /// <summary>For an opaque window: <paramref name="host"/> must be the topmost element, covering the window.</summary>
    internal static HdrBlackLevel OverOpaqueWindow(UIElement host, Compositor compositor, Microsoft.UI.WindowId window) =>
        new(host, compositor, window, null, null);

    /// <summary>
    /// For a see-through window: <paramref name="content"/> is the window's content, <paramref name="hider"/> an element
    /// wrapping it whose output is hidden while the correction shows, and <paramref name="host"/> a sibling of the hider
    /// that covers the window.
    /// </summary>
    internal static HdrBlackLevel ForSeeThroughWindow(FrameworkElement content, UIElement hider, UIElement host, Compositor compositor,
        Microsoft.UI.WindowId window) => new(host, compositor, window, content, hider);

    /// <summary>True while the window's display is in HDR, whether or not the correction is on.</summary>
    internal bool Hdr { get; private set; }

    /// <summary>True while the correction is drawn.</summary>
    internal bool Active => _layer.IsVisible;

    /// <summary>Raised on the UI thread when the display goes in or out of HDR.</summary>
    internal event Action? HdrChanged;

    /// <summary>Settings > Display > HDR > Keep dark tones deep in HDR.</summary>
    internal bool Enabled
    {
        get => _enabled;
        set
        {
            if (_enabled == value)
                return;
            _enabled = value;
            Update();
        }
    }

    private void Update()
    {
        bool hdr;
        try
        {
            hdr = _display?.GetAdvancedColorInfo()?.CurrentAdvancedColorKind == DisplayAdvancedColorKind.HighDynamicRange;
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            hdr = false;
        }
        bool changed = hdr != Hdr;
        Hdr = hdr;
        bool active = hdr && _enabled;
        if (active && _brush is null && !CreateBrush())
            active = false;
        if (_surface is not null)
        {
            // The surface renders the content every frame, so it only has a source while it is needed.
            _surface.SourceVisual = active && _content is not null ? ElementCompositionPreview.GetElementVisual(_content) : null;
            SizeSurface();
        }
        if (_hider is not null)
            _hider.Opacity = active ? 0 : 1;
        _layer.IsVisible = active;
        if (changed)
            HdrChanged?.Invoke();
    }

    private void SizeSurface()
    {
        if (_surface is null || _content is null)
            return;
        _surface.SourceSize = new Vector2((float)_content.ActualWidth, (float)_content.ActualHeight);
    }

    private bool CreateBrush()
    {
        try
        {
            var (a1, e1, o1) = HdrSettings.BlackLevelFirst;
            var (a2, e2, o2) = HdrSettings.BlackLevelSecond;
            // The transfer works on each pixel's color with its alpha taken out, but leaves alpha alone, so faint pixels at
            // the edge of a glow would come out as bright specks. Set alpha to 1 after the curve, then mask with the
            // original's alpha: the corrected color is premultiplied again and transparency stays exactly as drawn.
            var lift = new GammaTransferEffect
            {
                Name = "Lift",
                Source = new CompositionEffectSourceParameter("Source"),
                RedAmplitude = (float)a1, RedExponent = (float)e1, RedOffset = (float)o1,
                GreenAmplitude = (float)a1, GreenExponent = (float)e1, GreenOffset = (float)o1,
                BlueAmplitude = (float)a1, BlueExponent = (float)e1, BlueOffset = (float)o1,
                AlphaDisable = true,
                ClampOutput = true,
            };
            var corrected = new GammaTransferEffect
            {
                Name = "Shape",
                Source = lift,
                RedAmplitude = (float)a2, RedExponent = (float)e2, RedOffset = (float)o2,
                GreenAmplitude = (float)a2, GreenExponent = (float)e2, GreenOffset = (float)o2,
                BlueAmplitude = (float)a2, BlueExponent = (float)e2, BlueOffset = (float)o2,
                AlphaAmplitude = 0, AlphaExponent = 1, AlphaOffset = 1,
                ClampOutput = true,
            };
            var shape = new AlphaMaskEffect
            {
                Name = "Premultiply",
                Source = corrected,
                AlphaMask = new CompositionEffectSourceParameter("Source"),
            };
            var brush = _compositor.CreateEffectFactory(shape).CreateBrush();
            if (_content is null)
            {
                brush.SetSourceParameter("Source", _compositor.CreateBackdropBrush());
            }
            else
            {
                _surface = _compositor.CreateVisualSurface();
                var picture = _compositor.CreateSurfaceBrush(_surface);
                picture.Stretch = CompositionStretch.None;
                picture.HorizontalAlignmentRatio = 0;
                picture.VerticalAlignmentRatio = 0;
                brush.SetSourceParameter("Source", picture);
            }
            _brush = brush;
            _layer.Brush = brush;
            return true;
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or ArgumentException or NotSupportedException)
        {
            System.Diagnostics.Debug.WriteLine($"HDR black level correction unavailable: {error.Message}");
            return false;
        }
    }
}
