using System.Numerics;
using Microsoft.Graphics.Canvas;
using Microsoft.Graphics.Canvas.Brushes;
using Microsoft.Graphics.Canvas.Effects;
using Microsoft.Graphics.Canvas.UI.Composition;
using Microsoft.UI;
using Microsoft.UI.Composition;
using Microsoft.UI.Dispatching;
using Windows.Foundation;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Win2D drawing for the compositor. Each surface is drawn once on the GPU and then reused by any number of visuals,
/// so effects like the focus glow and the particle field cost nothing per frame on the UI thread. Surfaces remember how
/// they were drawn, and are redrawn automatically if the graphics device is lost (driver update, GPU reset, docking).
/// </summary>
internal sealed class SurfaceFactory
{
    /// <summary>Surfaces are drawn at twice their logical size, so they stay crisp at display scales up to 200%.</summary>
    internal const float Scale = 2;

    private readonly DispatcherQueue _queue;
    private readonly CompositionGraphicsDevice _graphicsDevice;
    private readonly List<(WeakReference<CompositionDrawingSurface> Surface, Action<CanvasDrawingSession, Size> Draw)> _drawn = [];
    private readonly Dictionary<(float Radius, WinColor Color), CompositionDrawingSurface> _rings = [];
    private CanvasDevice _device;
    private CompositionDrawingSurface? _bokeh, _glint, _ray;

    internal SurfaceFactory(Compositor compositor, DispatcherQueue queue)
    {
        _queue = queue;
        _device = CanvasDevice.GetSharedDevice();
        _device.DeviceLost += DeviceLost;
        _graphicsDevice = CanvasComposition.CreateCompositionGraphicsDevice(compositor, _device);
        _graphicsDevice.RenderingDeviceReplaced += (_, _) => _queue.TryEnqueue(() =>
        {
            RedrawAll();
            DeviceReplaced?.Invoke();
        });
    }

    /// <summary>
    /// Raised on the UI thread after the GPU device was replaced and the shared surfaces were redrawn. Owners of
    /// surfaces drawn from their own bitmaps (the backdrop) draw them again from the source.
    /// </summary>
    internal event Action? DeviceReplaced;

    /// <summary>The Win2D device behind every surface. Bitmaps drawn into a surface must be created on it.</summary>
    internal CanvasDevice Device => _device;

    // ---- Focus ring ----

    /// <summary>Space outside the tile kept for the soft glow, in logical pixels.</summary>
    internal const float GlowPad = 22;
    /// <summary>The gap between the tile's edge and the ring.</summary>
    internal const float RingGap = 5;
    private const float RingThickness = 2.5f;
    private const float GlowBlur = 7;

    /// <summary>
    /// A nine-grid brush that draws a rounded ring of light around any tile size: a crisp stroke over a blurred copy of
    /// itself. Place it on a visual that extends <see cref="RingOutset"/> past the tile on every side.
    /// </summary>
    internal CompositionNineGridBrush FocusRing(float cornerRadius, WinColor color)
    {
        var compositor = _graphicsDevice.Compositor;
        float radius = cornerRadius + RingGap;
        float inset = GlowPad + radius + RingThickness;
        if (!_rings.TryGetValue((cornerRadius, color), out var surface))
        {
            float side = (inset * 2 + 4) * Scale;
            surface = Create(new Size(side, side), (session, size) => DrawRing(session, size, radius, color));
            _rings[(cornerRadius, color)] = surface;
        }
        var brush = compositor.CreateNineGridBrush();
        var source = compositor.CreateSurfaceBrush(surface);
        source.Stretch = CompositionStretch.Fill;
        brush.Source = source;
        brush.SetInsets(inset * Scale);
        brush.SetInsetScales(1 / Scale);
        brush.IsCenterHollow = true;
        return brush;
    }

    /// <summary>How far the ring's visual reaches past the tile on each side.</summary>
    internal static float RingOutset => GlowPad + RingGap;

    private static void DrawRing(CanvasDrawingSession session, Size size, float radius, WinColor color)
    {
        var rect = new Rect(GlowPad * Scale, GlowPad * Scale, size.Width - GlowPad * Scale * 2, size.Height - GlowPad * Scale * 2);
        float r = radius * Scale;
        using var outline = new CanvasCommandList(session);
        using (var draw = outline.CreateDrawingSession())
            draw.DrawRoundedRectangle(rect, r, r, color, RingThickness * Scale * 2.2f);
        using var glow = new GaussianBlurEffect
        {
            Source = outline,
            BlurAmount = GlowBlur * Scale,
            BorderMode = EffectBorderMode.Soft,
            Optimization = EffectOptimization.Quality,
        };
        session.DrawImage(glow, 0, 0, new Rect(0, 0, size.Width, size.Height), .85f);
        session.DrawRoundedRectangle(rect, r, r, color, RingThickness * Scale);
    }

    // ---- Particles ----

    /// <summary>A soft out-of-focus disc with a faint brighter rim, like bokeh from a lens. White on transparent.</summary>
    internal CompositionDrawingSurface Bokeh => _bokeh ??= Create(new Size(128, 128), (session, size) =>
    {
        var center = new Vector2((float)size.Width / 2, (float)size.Height / 2);
        float radius = (float)size.Width / 2 - 2;
        using var fill = new CanvasRadialGradientBrush(session,
        [
            new CanvasGradientStop { Position = 0, Color = WinColor.FromArgb(0x70, 255, 255, 255) },
            new CanvasGradientStop { Position = .62f, Color = WinColor.FromArgb(0x48, 255, 255, 255) },
            new CanvasGradientStop { Position = .86f, Color = WinColor.FromArgb(0x80, 255, 255, 255) },
            new CanvasGradientStop { Position = .95f, Color = WinColor.FromArgb(0x30, 255, 255, 255) },
            new CanvasGradientStop { Position = 1, Color = WinColor.FromArgb(0, 255, 255, 255) },
        ])
        {
            Center = center,
            RadiusX = radius,
            RadiusY = radius,
        };
        session.FillCircle(center, radius, fill);
    });

    /// <summary>A small, bright point of light with a wide soft falloff. White on transparent.</summary>
    internal CompositionDrawingSurface Glint => _glint ??= Create(new Size(64, 64), (session, size) =>
    {
        var center = new Vector2((float)size.Width / 2, (float)size.Height / 2);
        float radius = (float)size.Width / 2;
        using var fill = new CanvasRadialGradientBrush(session,
        [
            new CanvasGradientStop { Position = 0, Color = WinColor.FromArgb(0xFF, 255, 255, 255) },
            new CanvasGradientStop { Position = .12f, Color = WinColor.FromArgb(0xD0, 255, 255, 255) },
            new CanvasGradientStop { Position = .35f, Color = WinColor.FromArgb(0x40, 255, 255, 255) },
            new CanvasGradientStop { Position = 1, Color = WinColor.FromArgb(0, 255, 255, 255) },
        ])
        {
            Center = center,
            RadiusX = radius,
            RadiusY = radius,
        };
        session.FillCircle(center, radius, fill);
    });

    // ---- Background light ----

    /// <summary>
    /// A shaft of light falling from the top: it fades in just below the top edge, widens as it falls, and fades out
    /// long before the bottom. Rotated around its top, a few of them read as light pouring through haze.
    /// </summary>
    internal CompositionDrawingSurface Ray => _ray ??= Pixels(96, 512, (x, y) =>
    {
        double u = (x + .5) / 48 - 1, v = (y + .5) / 512;
        double half = .32 + .68 * v;
        double across = Math.Exp(-3.2 * (u / half) * (u / half)) * (1 - SmoothStep(.82, 1, Math.Abs(u)));
        double along = SmoothStep(0, .1, v) * Math.Pow(1 - v, 1.7);
        return (byte)Math.Round(255 * across * along);
    });

    private static double SmoothStep(double edge0, double edge1, double x)
    {
        double t = Math.Clamp((x - edge0) / (edge1 - edge0), 0, 1);
        return t * t * (3 - 2 * t);
    }

    /// <summary>A white-on-transparent mask computed pixel by pixel, so falloffs follow exact curves.</summary>
    private CompositionDrawingSurface Pixels(int width, int height, Func<int, int, byte> alpha)
    {
        var pixels = new byte[width * height * 4];
        for (int y = 0; y < height; y++)
        {
            for (int x = 0; x < width; x++)
            {
                byte a = alpha(x, y);
                int index = (y * width + x) * 4;
                pixels[index] = pixels[index + 1] = pixels[index + 2] = pixels[index + 3] = a;
            }
        }
        return Premultiplied(width, height, pixels);
    }

    private CompositionDrawingSurface Premultiplied(int width, int height, byte[] pixels) =>
        Create(new Size(width, height), (session, _) =>
        {
            using var bitmap = CanvasBitmap.CreateFromBytes(session, pixels, width, height,
                global::Windows.Graphics.DirectX.DirectXPixelFormat.B8G8R8A8UIntNormalized, 96, CanvasAlphaMode.Premultiplied);
            session.DrawImage(bitmap);
        });

    // ---- Baked images ----

    /// <summary>
    /// A surface drawn once by its owner, which keeps the source and draws it again after <see cref="DeviceReplaced"/>.
    /// Returns null when the device is lost mid-draw; the owner retries once the new device is in place.
    /// </summary>
    internal CompositionDrawingSurface? Bake(Size pixels, Action<CanvasDrawingSession> draw)
    {
        var surface = _graphicsDevice.CreateDrawingSurface(pixels,
            Microsoft.Graphics.DirectX.DirectXPixelFormat.B8G8R8A8UIntNormalized,
            Microsoft.Graphics.DirectX.DirectXAlphaMode.Premultiplied);
        try
        {
            using var session = CanvasComposition.CreateDrawingSession(surface);
            session.Clear(Colors.Transparent);
            draw(session);
            return surface;
        }
        catch (Exception error) when (_device.IsDeviceLost(error.HResult))
        {
            surface.Dispose();
            return null;
        }
    }

    // ---- Drawing and device loss ----

    private CompositionDrawingSurface Create(Size size, Action<CanvasDrawingSession, Size> draw)
    {
        var surface = _graphicsDevice.CreateDrawingSurface(size,
            Microsoft.Graphics.DirectX.DirectXPixelFormat.B8G8R8A8UIntNormalized,
            Microsoft.Graphics.DirectX.DirectXAlphaMode.Premultiplied);
        Draw(surface, size, draw);
        _drawn.RemoveAll(entry => !entry.Surface.TryGetTarget(out _));
        _drawn.Add((new WeakReference<CompositionDrawingSurface>(surface), draw));
        return surface;
    }

    private void Draw(CompositionDrawingSurface surface, Size size, Action<CanvasDrawingSession, Size> draw)
    {
        try
        {
            using var session = CanvasComposition.CreateDrawingSession(surface);
            session.Clear(Colors.Transparent);
            draw(session, size);
        }
        catch (Exception error) when (_device.IsDeviceLost(error.HResult))
        {
            // RenderingDeviceReplaced fires once a new device is in place, and every surface is drawn again then.
        }
    }

    private void RedrawAll()
    {
        foreach (var (reference, draw) in _drawn.ToArray())
            if (reference.TryGetTarget(out var surface))
                Draw(surface, surface.Size, draw);
    }

    private void DeviceLost(CanvasDevice sender, object args)
    {
        sender.DeviceLost -= DeviceLost;
        _queue.TryEnqueue(() =>
        {
            _device = CanvasDevice.GetSharedDevice();
            _device.DeviceLost += DeviceLost;
            CanvasComposition.SetCanvasDevice(_graphicsDevice, _device);
        });
    }
}
