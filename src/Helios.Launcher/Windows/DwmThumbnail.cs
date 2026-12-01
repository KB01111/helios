using System.Runtime.InteropServices;
using Windows.Graphics;

namespace Helios_Launcher.Windows;

/// <summary>
/// A live preview of another window, drawn by the Desktop Window Manager straight from that window's own surface.
/// Nothing is copied or decoded: DWM composes it into Helios's window on the GPU, so a moving picture costs about as
/// much as a still one. The preview sits above Helios's content in the rectangle given, in physical pixels.
/// </summary>
internal sealed partial class DwmThumbnail : IDisposable
{
    private const uint FlagRectDestination = 0x1, FlagOpacity = 0x4, FlagVisible = 0x8, FlagSourceClientAreaOnly = 0x10;
    private nint _thumbnail;

    private DwmThumbnail(nint thumbnail) => _thumbnail = thumbnail;

    /// <summary>Starts a preview of <paramref name="source"/> inside <paramref name="destination"/>, or null if DWM refuses.</summary>
    internal static DwmThumbnail? Create(nint destination, nint source)
    {
        if (destination == 0 || source == 0)
            return null;
        return DwmRegisterThumbnail(destination, source, out nint thumbnail) == 0 && thumbnail != 0 ? new DwmThumbnail(thumbnail) : null;
    }

    /// <summary>The source window's size, for letterboxing the preview.</summary>
    internal SizeInt32 SourceSize => _thumbnail != 0 && DwmQueryThumbnailSourceSize(_thumbnail, out var size) == 0 ? size : default;

    /// <summary>Places the preview, fitted inside <paramref name="bounds"/> with the source's aspect ratio.</summary>
    internal void Show(RectInt32 bounds, byte opacity)
    {
        if (_thumbnail == 0)
            return;
        var source = SourceSize;
        var fitted = bounds;
        if (source.Width > 0 && source.Height > 0)
        {
            double scale = Math.Min(bounds.Width / (double)source.Width, bounds.Height / (double)source.Height);
            int width = (int)Math.Round(source.Width * scale), height = (int)Math.Round(source.Height * scale);
            fitted = new RectInt32(bounds.X + (bounds.Width - width) / 2, bounds.Y + (bounds.Height - height) / 2, width, height);
        }
        var properties = new Properties
        {
            Flags = FlagRectDestination | FlagOpacity | FlagVisible | FlagSourceClientAreaOnly,
            Destination = new NativeRect(fitted.X, fitted.Y, fitted.X + fitted.Width, fitted.Y + fitted.Height),
            Opacity = opacity,
            Visible = true,
            SourceClientAreaOnly = false,
        };
        DwmUpdateThumbnailProperties(_thumbnail, ref properties);
    }

    internal void SetOpacity(byte opacity)
    {
        if (_thumbnail == 0)
            return;
        var properties = new Properties { Flags = FlagOpacity, Opacity = opacity };
        DwmUpdateThumbnailProperties(_thumbnail, ref properties);
    }

    public void Dispose()
    {
        if (_thumbnail == 0)
            return;
        DwmUnregisterThumbnail(_thumbnail);
        _thumbnail = 0;
    }

    [StructLayout(LayoutKind.Sequential)]
    private readonly record struct NativeRect(int Left, int Top, int Right, int Bottom);

    [StructLayout(LayoutKind.Sequential)]
    private struct Properties
    {
        public uint Flags;
        public NativeRect Destination;
        public NativeRect Source;
        public byte Opacity;
        [MarshalAs(UnmanagedType.Bool)] public bool Visible;
        [MarshalAs(UnmanagedType.Bool)] public bool SourceClientAreaOnly;
    }

    [DllImport("dwmapi.dll")] private static extern int DwmRegisterThumbnail(nint destination, nint source, out nint thumbnail);
    [DllImport("dwmapi.dll")] private static extern int DwmUnregisterThumbnail(nint thumbnail);
    [DllImport("dwmapi.dll")] private static extern int DwmUpdateThumbnailProperties(nint thumbnail, ref Properties properties);
    [DllImport("dwmapi.dll")] private static extern int DwmQueryThumbnailSourceSize(nint thumbnail, out SizeInt32 size);
}
