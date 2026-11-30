using Helios.Library;
using Windows.Graphics.Imaging;

namespace Helios_Launcher.Graphics;

/// <summary>Samples each piece of art once, on a background thread, and remembers its dominant color.</summary>
internal static class ArtworkColors
{
    private const int Sample = 48;
    private const int Limit = 512;
    private static readonly Dictionary<string, (byte R, byte G, byte B)?> Cache = new(StringComparer.OrdinalIgnoreCase);
    private static readonly Queue<string> Order = new();

    /// <summary>The dominant color, or null for neutral art or a file that cannot be read. Call from the UI thread.</summary>
    internal static async Task<(byte R, byte G, byte B)?> DominantAsync(string? path)
    {
        if (path is null)
            return null;
        if (Cache.TryGetValue(path, out var cached))
            return cached;
        var color = await Task.Run(() => Read(path));
        if (Cache.TryAdd(path, color))
        {
            Order.Enqueue(path);
            if (Order.Count > Limit)
                Cache.Remove(Order.Dequeue());
        }
        return color;
    }

    private static async Task<(byte R, byte G, byte B)?> Read(string path)
    {
        try
        {
            if (!Uri.TryCreate(path, UriKind.Absolute, out var uri) || !uri.IsFile || uri.IsUnc || !File.Exists(path))
                return null;
            await using var file = File.OpenRead(path);
            using var stream = file.AsRandomAccessStream();
            var decoder = await BitmapDecoder.CreateAsync(stream);
            var pixels = await decoder.GetPixelDataAsync(BitmapPixelFormat.Bgra8, BitmapAlphaMode.Straight,
                new BitmapTransform { ScaledWidth = Sample, ScaledHeight = Sample, InterpolationMode = BitmapInterpolationMode.Linear },
                ExifOrientationMode.IgnoreExifOrientation, ColorManagementMode.DoNotColorManage);
            return ArtworkPalette.Dominant(pixels.DetachPixelData(), Sample, Sample);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException
            or ArgumentException or InvalidOperationException)
        {
            return null;
        }
    }
}
