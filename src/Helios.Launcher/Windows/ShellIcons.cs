using System.Collections.Concurrent;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.WindowsRuntime;
using System.Security.Cryptography;
using System.Text;
using Windows.Graphics.Imaging;

namespace Helios_Launcher.Windows;

/// <summary>Premultiplied BGRA pixels for an app icon.</summary>
internal sealed record IconPixels(int Width, int Height, byte[] Bgra);

/// <summary>
/// App icons from the Windows shell: executables, shortcuts and packaged apps (<c>shell:AppsFolder\AUMID</c>), at the
/// exact pixel size the screen needs. Shell extensions expect a single-threaded apartment, so one dedicated STA
/// thread does all the extraction; the UI thread never blocks on it. Recent icons stay in a small cache that is
/// dropped whenever a game has the foreground.
/// </summary>
internal static partial class ShellIcons
{
    private const int CacheLimit = 48;
    private static readonly BlockingCollection<(string Source, int Size, TaskCompletionSource<IconPixels?> Done)> Work = new();
    private static readonly Dictionary<(string, int), IconPixels?> Cache = [];
    private static readonly LinkedList<(string, int)> Order = new();
    private static readonly Lock Gate = new();
    private static Thread? _worker;

    /// <summary>The icon, or null when the shell has none. Completes off the UI thread; await it from the UI thread.</summary>
    internal static Task<IconPixels?> GetAsync(string? source, int size)
    {
        if (string.IsNullOrWhiteSpace(source) || size <= 0)
            return Task.FromResult<IconPixels?>(null);
        lock (Gate)
        {
            if (Cache.TryGetValue((source, size), out var cached))
            {
                Order.Remove((source, size));
                Order.AddFirst((source, size));
                return Task.FromResult(cached);
            }
            EnsureWorker();
        }
        var done = new TaskCompletionSource<IconPixels?>(TaskCreationOptions.RunContinuationsAsynchronously);
        Work.Add((source, size, done));
        return done.Task;
    }

    /// <summary>Drops cached pixels, so Helios stays small while a game runs.</summary>
    internal static void Trim()
    {
        lock (Gate)
        {
            Cache.Clear();
            Order.Clear();
        }
    }

    /// <summary>Saves an app's icon as a PNG for the library, once; later scans reuse the file.</summary>
    internal static async Task<string?> CachePngAsync(string source, string directory, int size, CancellationToken cancellation)
    {
        string name = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes($"{source}|{size}")))[..32] + ".png";
        string path = Path.Combine(directory, name);
        if (File.Exists(path))
            return path;
        var icon = await GetAsync(source, size).WaitAsync(cancellation);
        if (icon is null)
            return null;
        string temporary = $"{path}.{Guid.NewGuid():N}.tmp"; // Concurrent requests for one icon never share a file.
        try
        {
            Directory.CreateDirectory(directory);
            await using (var file = File.Create(temporary))
            {
                var encoder = await BitmapEncoder.CreateAsync(BitmapEncoder.PngEncoderId, file.AsRandomAccessStream());
                encoder.SetPixelData(BitmapPixelFormat.Bgra8, BitmapAlphaMode.Premultiplied, (uint)icon.Width, (uint)icon.Height, 96, 96, icon.Bgra);
                await encoder.FlushAsync();
            }
            File.Move(temporary, path, overwrite: true);
            return path;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or COMException)
        {
            return null;
        }
        finally
        {
            try
            {
                File.Delete(temporary);
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                // A leftover temporary file is harmless.
            }
        }
    }

    private static void EnsureWorker()
    {
        if (_worker is not null)
            return;
        _worker = new Thread(Run) { IsBackground = true, Name = "Helios shell icons", Priority = ThreadPriority.BelowNormal };
        _worker.SetApartmentState(ApartmentState.STA);
        _worker.Start();
    }

    private static void Run()
    {
        foreach (var (source, size, done) in Work.GetConsumingEnumerable())
        {
            IconPixels? icon;
            lock (Gate)
                Cache.TryGetValue((source, size), out icon);
            if (icon is null)
            {
                try
                {
                    icon = Extract(source, size);
                }
                catch (Exception error) when (error is COMException or ArgumentException or InvalidCastException or IOException)
                {
                    icon = null;
                }
                lock (Gate)
                {
                    if (!Cache.ContainsKey((source, size)))
                    {
                        Cache[(source, size)] = icon;
                        Order.AddFirst((source, size));
                        while (Order.Count > CacheLimit)
                        {
                            Cache.Remove(Order.Last!.Value);
                            Order.RemoveLast();
                        }
                    }
                }
            }
            done.TrySetResult(icon);
        }
    }

    private static unsafe IconPixels? Extract(string source, int size)
    {
        var factoryId = ImageFactoryId;
        if (SHCreateItemFromParsingName(source, 0, in factoryId, out nint factory) != 0 || factory == 0)
            return null;
        nint bitmap = 0;
        try
        {
            // IShellItemImageFactory::GetImage is the first method after IUnknown (vtable slot 3). Calling through the
            // vtable keeps this free of built-in COM marshalling, which trimming and Native AOT do not support.
            var getImage = (delegate* unmanaged[Stdcall]<nint, NativeSize, int, nint*, int>)(*(nint**)factory)[3];
            // Icon only (never a document thumbnail); a larger size is fine, it is scaled down on the GPU.
            if (getImage(factory, new NativeSize(size, size), SiigbfIconOnly | SiigbfBiggerSizeOk, &bitmap) != 0 || bitmap == 0)
                return null;
            return Pixels(bitmap);
        }
        finally
        {
            if (bitmap != 0)
                DeleteObject(bitmap);
            Marshal.Release(factory);
        }
    }

    private static IconPixels? Pixels(nint bitmap)
    {
        if (GetObject(bitmap, Marshal.SizeOf<NativeBitmap>(), out var info) == 0 || info.Width <= 0 || info.Height == 0)
            return null;
        int width = info.Width, height = Math.Abs(info.Height);
        var header = new BitmapInfoHeader
        {
            Size = Marshal.SizeOf<BitmapInfoHeader>(),
            Width = width,
            Height = -height, // Top-down rows.
            Planes = 1,
            BitCount = 32,
        };
        var pixels = new byte[width * height * 4];
        nint screen = GetDC(0);
        try
        {
            if (GetDIBits(screen, bitmap, 0, (uint)height, pixels, ref header, 0) == 0)
                return null;
        }
        finally
        {
            ReleaseDC(0, screen);
        }

        // The shell hands back premultiplied alpha. Bitmaps without an alpha channel come back fully transparent;
        // those are opaque. Clamp so every pixel is valid premultiplied data for the compositor.
        bool anyAlpha = false;
        for (int index = 3; index < pixels.Length; index += 4)
            if (pixels[index] != 0)
            {
                anyAlpha = true;
                break;
            }
        for (int index = 0; index < pixels.Length; index += 4)
        {
            byte alpha = anyAlpha ? pixels[index + 3] : (byte)255;
            pixels[index + 3] = alpha;
            pixels[index] = Math.Min(pixels[index], alpha);
            pixels[index + 1] = Math.Min(pixels[index + 1], alpha);
            pixels[index + 2] = Math.Min(pixels[index + 2], alpha);
        }
        return new IconPixels(width, height, pixels);
    }

    private const int SiigbfBiggerSizeOk = 0x1, SiigbfIconOnly = 0x4;

    [StructLayout(LayoutKind.Sequential)]
    private readonly record struct NativeSize(int Width, int Height);

    [StructLayout(LayoutKind.Sequential)]
    private struct NativeBitmap
    {
        public int Type, Width, Height, WidthBytes;
        public ushort Planes, BitsPixel;
        public nint Bits;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BitmapInfoHeader
    {
        public int Size, Width, Height;
        public ushort Planes, BitCount;
        public uint Compression, SizeImage;
        public int XPelsPerMeter, YPelsPerMeter;
        public uint ClrUsed, ClrImportant;
        // BITMAPINFO's color table; unused for 32-bit BI_RGB, but GetDIBits may write the masks here.
        public uint Mask0, Mask1, Mask2;
    }

    /// <summary>IID_IShellItemImageFactory.</summary>
    private static readonly Guid ImageFactoryId = new("bcc18b79-ba16-442f-80c4-8a59c30c463b");

    [LibraryImport("shell32.dll", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int SHCreateItemFromParsingName(string path, nint bindContext, in Guid id, out nint item);

    [DllImport("gdi32.dll")] private static extern int GetObject(nint handle, int size, out NativeBitmap bitmap);
    [DllImport("gdi32.dll")] private static extern int GetDIBits(nint dc, nint bitmap, uint start, uint lines, byte[] bits, ref BitmapInfoHeader info, uint usage);
    [DllImport("gdi32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool DeleteObject(nint handle);
    [DllImport("user32.dll")] private static extern nint GetDC(nint window);
    [DllImport("user32.dll")] private static extern int ReleaseDC(nint window, nint dc);
}
