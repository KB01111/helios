using System.Numerics;
using System.Runtime.InteropServices.WindowsRuntime;
using Microsoft.Graphics.Canvas;
using Microsoft.Graphics.Canvas.Effects;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Hosting;
using Windows.Graphics.Imaging;

namespace Helios_Launcher.Graphics;

/// <summary>
/// The ambient game-art background, finished with a radial vignette. The blur and color grade are baked: each picture
/// is decoded once, then blurred and graded with Win2D into a small static surface, so the compositor only scales a
/// texture every frame instead of re-running a full-screen Gaussian blur. That keeps the living zoom nearly free on
/// the GPU, which is what lets the dashboard hold the display's full refresh rate (240 Hz and up) on integrated
/// graphics. Changing the picture or the blur strength bakes again and crossfades, new art on top, so the screen
/// never dips toward the base color mid-fade.
/// With a living background, the whole picture also breathes: a very slow zoom whose anchor wanders across the
/// frame, so the art pans gently like a console's dynamic theme. It stops whenever a game has the foreground.
/// </summary>
internal sealed partial class CinematicBackdrop
{
    private const float SettleScale = 1.07f;
    /// <summary>Art is decoded no larger than this on its long side; sharp layouts at 1440p still get native detail.</summary>
    private const uint DecodeLimit = 2560;
    /// <summary>Blurred art is baked small enough that the blur spans about this many surface pixels.</summary>
    private const float BakedBlurPixels = 8;

    private readonly GraphicsEngine _graphics;
    private readonly ContainerVisual _root;
    private readonly LayerVisual _artwork;
    private readonly Layer _a, _b;
    private readonly SpriteVisual _vignette;
    private Layer _front;
    private Art? _art;
    private string? _path;
    private int _request, _transition;
    private float _opacity = .55f;
    private float _blur;
    private float _bakedCover, _bakedBlur = -1, _bakedSaturation = -1;
    private Vector2 _size;
    private bool _living, _artworkFadingOut;

    internal CinematicBackdrop(UIElement host, GraphicsEngine graphics)
    {
        _graphics = graphics;
        var compositor = graphics.Compositor;
        _root = compositor.CreateContainerVisual();
        // Flatten the crossfade before applying the layout's opacity.
        _artwork = compositor.CreateLayerVisual();
        _artwork.RelativeSizeAdjustment = Vector2.One;
        _artwork.Opacity = _opacity;
        _root.Children.InsertAtTop(_artwork);
        _a = new Layer(compositor.CreateSpriteVisual());
        _b = new Layer(compositor.CreateSpriteVisual());
        _front = _a;
        foreach (var layer in new[] { _a, _b })
        {
            layer.Visual.RelativeSizeAdjustment = Vector2.One;
            layer.Visual.Opacity = 0;
            _artwork.Children.InsertAtTop(layer.Visual);
        }

        // Darkened corners pull the eye toward the hero and the shelf; drawn as a gradient, so it costs almost nothing.
        var vignette = compositor.CreateRadialGradientBrush();
        vignette.EllipseCenter = new Vector2(.5f, .45f);
        vignette.EllipseRadius = new Vector2(.75f, .8f);
        vignette.ColorStops.Add(compositor.CreateColorGradientStop(.55f, global::Windows.UI.Color.FromArgb(0, 13, 15, 21)));
        vignette.ColorStops.Add(compositor.CreateColorGradientStop(.8f, global::Windows.UI.Color.FromArgb(0x46, 13, 15, 21)));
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
        graphics.Surfaces.DeviceReplaced += DeviceReplaced;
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
        if (_art is not null)
            Fade(_artwork, opacity, 450);
    }

    /// <summary>Eases the blur to a new strength, for example sharper art on a game's details page.</summary>
    internal void SetBlur(float amount)
    {
        if (Math.Abs(amount - _blur) < .01f)
            return;
        _blur = amount;
        float blur = _graphics.Profile.Blur ? amount : 0;
        if (_art is { } art && !_graphics.Suspended && Math.Abs(blur - _bakedBlur) > .01f)
            Present(art, Transition.Crossfade);
    }

    /// <summary>Crossfades to a new picture, or to nothing. The new art settles from a slight zoom.</summary>
    internal void Show(string? path)
    {
        if (path == _path)
            return;
        _path = path;
        _ = LoadAsync(path, Transition.Reveal);
    }

    private enum Transition
    {
        /// <summary>New art: it fades in over the old one and settles from a slight zoom.</summary>
        Reveal,
        /// <summary>The same art baked differently (blur or grade): a plain crossfade.</summary>
        Crossfade,
        /// <summary>Back from the background or after a resize: no animation.</summary>
        Instant,
    }

    private async Task LoadAsync(string? path, Transition transition)
    {
        int request = ++_request;
        if (_graphics.Suspended)
            return;
        Art? art = null;
        if (path is not null)
        {
            var decoded = await Task.Run(() => DecodeAsync(path));
            if (request != _request || _graphics.Suspended)
                return; // A newer picture was requested, or a game took the foreground, while this one decoded.
            if (decoded is { } pixels)
            {
                try
                {
                    art = new Art(CanvasBitmap.CreateFromBytes(_graphics.Surfaces.Device, pixels.Bytes, pixels.Width, pixels.Height,
                        global::Windows.Graphics.DirectX.DirectXPixelFormat.B8G8R8A8UIntNormalized, 96, CanvasAlphaMode.Premultiplied));
                }
                catch (Exception error) when (error is System.Runtime.InteropServices.COMException or ArgumentException or ObjectDisposedException)
                {
                    art = null; // The device went away; DeviceReplaced loads the art again.
                }
            }
        }
        _art?.Dispose();
        _art = art;
        if (art is null)
        {
            // Nothing to show: fade the current picture out.
            int fade = ++_transition;
            _artworkFadingOut = true;
            Fade(_artwork, 0, 520);
            Motion.After(Motion.Enabled ? 560 : 0, () =>
            {
                if (fade != _transition)
                    return;
                HideLayer(_a);
                HideLayer(_b);
            });
            return;
        }
        Present(art, transition);
    }

    /// <summary>Decodes art off the UI thread to premultiplied BGRA, no larger than <see cref="DecodeLimit"/>.</summary>
    private static async Task<(byte[] Bytes, int Width, int Height)?> DecodeAsync(string path)
    {
        try
        {
            if (!Uri.TryCreate(path, UriKind.Absolute, out var uri) || !uri.IsFile || uri.IsUnc || !File.Exists(path))
                return null;
            await using var file = File.OpenRead(path);
            using var stream = file.AsRandomAccessStream();
            var decoder = await BitmapDecoder.CreateAsync(stream);
            uint width = decoder.OrientedPixelWidth, height = decoder.OrientedPixelHeight;
            if (width == 0 || height == 0)
                return null;
            double scale = Math.Min(1, (double)DecodeLimit / Math.Max(width, height));
            uint scaledWidth = Math.Max(1, (uint)Math.Round(width * scale)), scaledHeight = Math.Max(1, (uint)Math.Round(height * scale));
            // The transform scales before orientation is applied, so swap the target for rotated photos.
            bool rotated = width != decoder.PixelWidth;
            var transform = new BitmapTransform
            {
                ScaledWidth = rotated ? scaledHeight : scaledWidth,
                ScaledHeight = rotated ? scaledWidth : scaledHeight,
                InterpolationMode = BitmapInterpolationMode.Fant,
            };
            var data = await decoder.GetPixelDataAsync(BitmapPixelFormat.Bgra8, BitmapAlphaMode.Premultiplied, transform,
                ExifOrientationMode.RespectExifOrientation, ColorManagementMode.ColorManageToSRgb);
            byte[] bytes = data.DetachPixelData();
            return bytes.Length == scaledWidth * scaledHeight * 4 ? (bytes, (int)scaledWidth, (int)scaledHeight) : null;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException
            or ArgumentException or InvalidOperationException)
        {
            return null;
        }
    }

    /// <summary>Bakes the art at the current blur and grade, and brings it on screen.</summary>
    private void Present(Art art, Transition transition)
    {
        var target = transition == Transition.Instant ? _front : Other(_front);
        if (Bake(art) is not { } surface)
            return;
        int fade = ++_transition;
        bool hasOutgoing = _front.IsVisible;
        if (!hasOutgoing || transition == Transition.Instant || !Motion.Enabled)
            Fade(_artwork, _opacity, 0);
        else if (_artworkFadingOut)
            Fade(_artwork, _opacity, 450);
        _artworkFadingOut = false;
        target.Set(surface, _graphics.Compositor);
        var visual = target.Visual;
        visual.CenterPoint = new Vector3(_size / 2, 0);

        if (transition == Transition.Instant || !Motion.Enabled)
        {
            HideLayer(Other(target));
            visual.StopAnimation("Scale");
            visual.Scale = Vector3.One;
            visual.StopAnimation("Opacity");
            visual.Opacity = 1;
            target.IsVisible = true;
            _front = target;
            return;
        }

        // The incoming layer goes on top and fades in over the outgoing one, which stays put underneath until the fade
        // is done: a true crossfade, without the dip toward the base color that fading both layers would cause.
        var outgoing = _front;
        _front = target;
        _artwork.Children.Remove(visual);
        _artwork.Children.InsertAtTop(visual);
        target.IsVisible = true;
        visual.StopAnimation("Opacity");
        visual.Opacity = 0;
        double duration = transition == Transition.Reveal ? 560 : 600;
        if (transition == Transition.Reveal)
        {
            visual.Scale = new Vector3(SettleScale, SettleScale, 1);
            var settle = _graphics.Compositor.CreateVector3KeyFrameAnimation();
            settle.InsertKeyFrame(1, Vector3.One, Motion.Decelerate);
            settle.Duration = Motion.Ms(1400);
            visual.StartAnimation("Scale", settle);
        }
        Motion.Scalar(visual, "Opacity", 1, duration, Motion.EaseInOut);
        Motion.After(duration + 40, () =>
        {
            if (fade == _transition)
                HideLayer(outgoing);
        });
    }

    /// <summary>
    /// Draws the art blurred and color graded into a static surface. Blurred art is baked small: a 26 DIP blur hides
    /// any detail a full-size bake would keep, and a small texture is cheaper to sample every frame.
    /// </summary>
    private CompositionDrawingSurface? Bake(Art art)
    {
        var profile = _graphics.Profile;
        var bitmap = art.Bitmap;
        float width = bitmap.SizeInPixels.Width, height = bitmap.SizeInPixels.Height;
        // DIPs on screen per source pixel, as UniformToFill shows it.
        float cover = _size.X > 0 && _size.Y > 0 ? Math.Max(_size.X / width, _size.Y / height) : 1;
        _bakedCover = cover;
        float blur = profile.Blur ? _blur : 0;
        float shrink = 1, sigma = 0;
        if (blur > .5f)
        {
            shrink = Math.Clamp(BakedBlurPixels * cover / blur, .2f, 1);
            sigma = blur * shrink / cover;
        }
        var size = new global::Windows.Foundation.Size(Math.Max(1, Math.Round(width * shrink)), Math.Max(1, Math.Round(height * shrink)));
        float saturation = profile.Saturation;
        _bakedBlur = blur;
        _bakedSaturation = saturation;
        try
        {
            return _graphics.Surfaces.Bake(size, session =>
            {
                ICanvasImage image = bitmap;
                using var scale = shrink < 1
                    ? new ScaleEffect { Source = image, Scale = new Vector2(shrink), InterpolationMode = CanvasImageInterpolation.HighQualityCubic, BorderMode = EffectBorderMode.Hard }
                    : null;
                if (scale is not null)
                    image = scale;
                using var blurred = sigma > 0
                    ? new GaussianBlurEffect { Source = image, BlurAmount = sigma, BorderMode = EffectBorderMode.Hard, Optimization = EffectOptimization.Quality }
                    : null;
                if (blurred is not null)
                    image = blurred;
                using var graded = Math.Abs(saturation - 1) > .001f
                    ? new ColorMatrixEffect { Source = image, ColorMatrix = Saturate(saturation) }
                    : null;
                if (graded is not null)
                    image = graded;
                session.DrawImage(image);
            });
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or ObjectDisposedException)
        {
            return null; // The bitmap's device is gone; DeviceReplaced loads the art again.
        }
    }

    private Layer Other(Layer layer) => layer == _a ? _b : _a;

    private static void HideLayer(Layer layer)
    {
        layer.IsVisible = false;
        layer.Visual.StopAnimation("Opacity");
        layer.Visual.Opacity = 0;
    }

    private static void Fade(Visual visual, float to, double durationMs)
    {
        if (!Motion.Enabled || durationMs == 0)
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
        // The blur is baked for the screen size; bake again only when the change would visibly alter its strength.
        if (_art is { } art && _blur > .5f && !_graphics.Suspended)
        {
            float cover = Math.Max(_size.X / art.Bitmap.SizeInPixels.Width, _size.Y / art.Bitmap.SizeInPixels.Height);
            if (_bakedCover <= 0 || Math.Abs(cover / _bakedCover - 1) > .15f)
                Present(art, Transition.Instant);
        }
    }

    /// <summary>Quality changed: bake the current art again if its blur or grade changed.</summary>
    private void Rebuild()
    {
        var profile = _graphics.Profile;
        _vignette.IsVisible = profile.Vignette;
        float blur = profile.Blur ? _blur : 0;
        if (_art is { } art && !_graphics.Suspended && (Math.Abs(blur - _bakedBlur) > .01f || Math.Abs(profile.Saturation - _bakedSaturation) > .001f))
            Present(art, Transition.Crossfade);
        UpdateLiving();
    }

    private void SuspendChanged()
    {
        // While a game runs, drop the decoded art and the baked surfaces so the GPU memory goes back to the game.
        if (_graphics.Suspended)
        {
            _request++;
            _transition++;
            _art?.Dispose();
            _art = null;
            _a.Release();
            _b.Release();
        }
        else
        {
            _ = LoadAsync(_path, Transition.Instant);
        }
        UpdateLiving();
    }

    private void DeviceReplaced()
    {
        _art?.Dispose();
        _art = null;
        if (!_graphics.Suspended)
            _ = LoadAsync(_path, Transition.Instant);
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

    /// <summary>A decoded picture, kept so a blur or quality change can bake it again without reading the file.</summary>
    private sealed partial class Art(CanvasBitmap bitmap) : IDisposable
    {
        internal CanvasBitmap Bitmap { get; } = bitmap;
        public void Dispose() => Bitmap.Dispose();
    }

    private sealed class Layer(SpriteVisual visual)
    {
        private CompositionDrawingSurface? _surface;
        private CompositionSurfaceBrush? _brush;

        internal SpriteVisual Visual { get; } = visual;
        internal bool IsVisible { get; set; }

        internal void Set(CompositionDrawingSurface surface, Compositor compositor)
        {
            var brush = compositor.CreateSurfaceBrush(surface);
            brush.Stretch = CompositionStretch.UniformToFill;
            brush.HorizontalAlignmentRatio = .5f;
            brush.VerticalAlignmentRatio = .3f;
            Visual.Brush = brush;
            _brush?.Dispose();
            _surface?.Dispose();
            _brush = brush;
            _surface = surface;
        }

        internal void Release()
        {
            Visual.StopAnimation("Opacity");
            Visual.StopAnimation("Scale");
            Visual.Brush = null;
            _brush?.Dispose();
            _brush = null;
            _surface?.Dispose();
            _surface = null;
            Visual.Opacity = 0;
            IsVisible = false;
        }
    }
}
