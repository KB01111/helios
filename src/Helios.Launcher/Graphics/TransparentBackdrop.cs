using System.Runtime.InteropServices;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher.Graphics;

/// <summary>
/// A see-through window background. The app switcher draws over whatever is on screen and fades away into the app
/// the player picked, so its window must be transparent where nothing is drawn: a system backdrop that is a fully
/// transparent system-compositor brush does exactly that, with no blur pass and no extra GPU surface.
/// </summary>
internal sealed partial class TransparentBackdrop : SystemBackdrop
{
    private static global::Windows.UI.Composition.Compositor? _compositor;
    private static nint _queueController;

    protected override void OnTargetConnected(ICompositionSupportsSystemBackdrop connectedTarget, XamlRoot xamlRoot)
    {
        base.OnTargetConnected(connectedTarget, xamlRoot);
        connectedTarget.SystemBackdrop = SystemCompositor().CreateColorBrush(global::Windows.UI.Color.FromArgb(0, 0, 0, 0));
    }

    protected override void OnTargetDisconnected(ICompositionSupportsSystemBackdrop disconnectedTarget)
    {
        disconnectedTarget.SystemBackdrop = null;
        base.OnTargetDisconnected(disconnectedTarget);
    }

    /// <summary>The system (Windows.UI) compositor needs a Windows.System dispatcher queue on this thread.</summary>
    private static global::Windows.UI.Composition.Compositor SystemCompositor()
    {
        if (_compositor is not null)
            return _compositor;
        if (global::Windows.System.DispatcherQueue.GetForCurrentThread() is null && _queueController == 0)
        {
            var options = new DispatcherQueueOptions { Size = Marshal.SizeOf<DispatcherQueueOptions>(), ThreadType = 2, ApartmentType = 0 };
            Marshal.ThrowExceptionForHR(CreateDispatcherQueueController(options, out _queueController));
        }
        return _compositor = new global::Windows.UI.Composition.Compositor();
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DispatcherQueueOptions
    {
        public int Size;
        public int ThreadType; // DQTYPE_THREAD_CURRENT
        public int ApartmentType; // DQTAT_COM_NONE
    }

    [DllImport("CoreMessaging.dll")]
    private static extern int CreateDispatcherQueueController(DispatcherQueueOptions options, out nint controller);
}
