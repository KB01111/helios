using System.Runtime.InteropServices;
using System.Runtime.InteropServices.WindowsRuntime;
using Windows.Graphics;
using Windows.Graphics.Imaging;

namespace Helios_Launcher;

/// <summary>
/// Headless inspection for development. With <c>HELIOS_INSPECT</c> set to an existing folder, Helios keeps its windows
/// off-screen, never takes the foreground, and the app switcher records a timed series of frames there as PNG files
/// (rendered in-process by XAML, so nothing on the real desktop is captured or disturbed). Drive it through
/// UI Automation, for example by invoking Settings, then "Open the app switcher".
/// </summary>
internal static class Inspection
{
    internal static string? Folder { get; } =
        Environment.GetEnvironmentVariable("HELIOS_INSPECT") is { Length: > 0 } folder && Directory.Exists(folder) ? folder : null;

    internal static bool Enabled => Folder is not null;

    /// <summary>
    /// With <c>HELIOS_INSPECT_SHELL=1</c> as well, the off-screen window presents as the shell (what full screen and
    /// Xbox mode show), so the shell's Work desktop and Play home can be inspected without taking over the screen.
    /// </summary>
    internal static bool Shell { get; } = Enabled && Environment.GetEnvironmentVariable("HELIOS_INSPECT_SHELL") == "1";

    /// <summary>The same size as <paramref name="monitor"/>, far to the left of every display.</summary>
    internal static RectInt32 OffScreen(RectInt32 monitor) => new(-monitor.Width - 8000, 0, monitor.Width, monitor.Height);

    /// <summary>
    /// Renders a XAML tree to <c>&lt;Folder&gt;/&lt;name&gt;.png</c> with XAML's own renderer: in-process, with no
    /// desktop capture, so it works off-screen. Composition-only layers and DWM previews are not included.
    /// </summary>
    internal static async Task CaptureAsync(Microsoft.UI.Xaml.UIElement root, string name)
    {
        if (Folder is null)
            return;
        try
        {
            var target = new Microsoft.UI.Xaml.Media.Imaging.RenderTargetBitmap();
            await target.RenderAsync(root);
            var buffer = await target.GetPixelsAsync();
            byte[] pixels = buffer.ToArray();
            for (int index = 3; index < pixels.Length; index += 4)
            {
                // Composite over black, as the transparent window would over a dark game.
                pixels[index] = 255;
            }
            await using var file = File.Create(Path.Combine(Folder, name + ".png"));
            var encoder = await BitmapEncoder.CreateAsync(BitmapEncoder.PngEncoderId, file.AsRandomAccessStream());
            encoder.SetPixelData(BitmapPixelFormat.Bgra8, BitmapAlphaMode.Ignore, (uint)target.PixelWidth, (uint)target.PixelHeight, 96, 96, pixels);
            await encoder.FlushAsync();
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or COMException or ArgumentException)
        {
            File.AppendAllText(Path.Combine(Folder, "errors.txt"), $"{name}: {error.Message}{Environment.NewLine}");
        }
    }
}
