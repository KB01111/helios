using Helios.Library;
using Windows.Graphics.Imaging;

namespace Helios_Launcher.Graphics;

/// <summary>Samples each piece of art once, on a background thread, and remembers its palette.</summary>
internal static class ArtworkColors
{
    private const int Sample = 48;
    private const int Limit = 512;
    private static readonly Dictionary<string, IReadOnlyList<(byte R, byte G, byte B)>> Cache = new(StringComparer.OrdinalIgnoreCase);
    private static readonly Queue<string> Order = new();

    /// <summary>
    /// Up to three distinct vivid colors, the dominant one first, or none for neutral art or a file that cannot be
    /// read. Call from the UI thread.
    /// </summary>
    internal static async Task<IReadOnlyList<(byte R, byte G, byte B)>> PaletteAsync(string? path, CancellationToken cancellation = default)
    {
        if (path is null)
            return [];
        if (Cache.TryGetValue(path, out var cached))
            return cached;
        var colors = await Task.Run(() => Read(path, cancellation), cancellation);
        cancellation.ThrowIfCancellationRequested();
        if (Cache.TryAdd(path, colors))
        {
            Order.Enqueue(path);
            if (Order.Count > Limit)
                Cache.Remove(Order.Dequeue());
        }
        return colors;
    }

    private static async Task<IReadOnlyList<(byte R, byte G, byte B)>> Read(string path, CancellationToken cancellation)
    {
        try
        {
            if (!Uri.TryCreate(path, UriKind.Absolute, out var uri) || !uri.IsFile || uri.IsUnc || !File.Exists(path))
                return [];
            await using var file = File.OpenRead(path);
            using var stream = file.AsRandomAccessStream();
            var decoder = await BitmapDecoder.CreateAsync(stream).AsTask(cancellation);
            var pixels = await decoder.GetPixelDataAsync(BitmapPixelFormat.Bgra8, BitmapAlphaMode.Straight,
                new BitmapTransform { ScaledWidth = Sample, ScaledHeight = Sample, InterpolationMode = BitmapInterpolationMode.Linear },
                ExifOrientationMode.IgnoreExifOrientation, ColorManagementMode.DoNotColorManage).AsTask(cancellation);
            return ArtworkPalette.Palette(pixels.DetachPixelData(), Sample, Sample);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException
            or ArgumentException or InvalidOperationException)
        {
            return [];
        }
    }
}
