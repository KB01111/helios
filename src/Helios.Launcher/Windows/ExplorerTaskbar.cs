using System.Runtime.InteropServices;

namespace Helios_Launcher.Windows;

/// <summary>
/// Explorer's taskbars while Helios stands in for the Windows desktop without Xbox mode (Helios mode's full-screen
/// route, and "Use Helios instead of the Windows desktop" on a PC without Xbox mode). The taskbars are hidden and each
/// monitor's work area is given back, so an app opened from Helios maximizes over the whole screen as it would under
/// a shell with no taskbar. Every way out shows them again: leaving Helios mode, closing Helios, process exit, and the
/// next start after a crash (the Helios mode session is stale then). Hiding is a window state, not a setting: nothing
/// is written to Explorer's configuration, and an Explorer restart brings its taskbar back by itself.
/// </summary>
internal static class ExplorerTaskbar
{
    private const int SwHide = 0, SwShowNoActivate = 8;
    private const uint SpiSetWorkArea = 0x002F, SpifSendChange = 0x0002;

    private static readonly Lock Gate = new();
    private static readonly List<nint> HiddenBars = [];
    private static readonly List<(Rect Monitor, Rect Work)> SavedWorkAreas = [];
    private static bool _exitHooked;

    internal static bool IsHidden
    {
        get
        {
            lock (Gate)
                return HiddenBars.Count > 0;
        }
    }

    /// <summary>Hides the primary and secondary taskbars and lets every monitor's work area cover the full monitor.</summary>
    internal static void Hide()
    {
        if (Inspection.Enabled)
            return; // Headless inspection never touches the real desktop.
        lock (Gate)
        {
            if (!_exitHooked)
            {
                _exitHooked = true;
                AppDomain.CurrentDomain.ProcessExit += (_, _) => Restore();
                AppDomain.CurrentDomain.UnhandledException += (_, _) => Restore();
            }
            foreach (nint bar in TaskbarWindows())
            {
                if (HiddenBars.Contains(bar) || !IsWindowVisible(bar))
                    continue;
                ShowWindow(bar, SwHide);
                HiddenBars.Add(bar);
            }
            if (HiddenBars.Count > 0 && SavedWorkAreas.Count == 0)
                ExpandWorkAreas();
        }
    }

    /// <summary>
    /// Shows the taskbars again and restores the work areas. With <paramref name="any"/>, also shows taskbars another
    /// Helios process hid (a crash left them hidden), which this process has no record of.
    /// </summary>
    internal static void Restore(bool any = false)
    {
        if (Inspection.Enabled)
            return;
        lock (Gate)
        {
            foreach (nint bar in any ? [.. HiddenBars.Union(TaskbarWindows())] : HiddenBars)
            {
                if (IsWindow(bar) && !IsWindowVisible(bar))
                    ShowWindow(bar, SwShowNoActivate);
            }
            HiddenBars.Clear();
            if (SavedWorkAreas.Count > 0)
            {
                var currentMonitors = new HashSet<Rect>(EnumMonitors().Select(m => m.Monitor));
                foreach (var (monitor, work) in SavedWorkAreas)
                {
                    if (!currentMonitors.Contains(monitor))
                        continue; // Display bounds changed during the session; skip applying a stale work area.
                    var copy = work;
                    SystemParametersInfo(SpiSetWorkArea, 0, ref copy, SpifSendChange);
                }
                SavedWorkAreas.Clear();
            }
        }
    }

    private static List<nint> TaskbarWindows()
    {
        var bars = new List<nint>();
        if (FindWindowEx(0, 0, "Shell_TrayWnd", null) is var primary and not 0)
            bars.Add(primary);
        nint secondary = 0;
        while ((secondary = FindWindowEx(0, secondary, "Shell_SecondaryTrayWnd", null)) != 0)
            bars.Add(secondary);
        return bars;
    }

    private static void ExpandWorkAreas()
    {
        foreach (var (monitor, work) in EnumMonitors())
        {
            if (monitor.Equals(work))
                continue;
            var full = monitor;
            if (SystemParametersInfo(SpiSetWorkArea, 0, ref full, SpifSendChange))
                SavedWorkAreas.Add((monitor, work));
        }
    }

    private static List<(Rect Monitor, Rect Work)> EnumMonitors()
    {
        var monitors = new List<(Rect Monitor, Rect Work)>();
        EnumDisplayMonitors(0, 0, (monitor, _, _, _) =>
        {
            var info = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
            if (GetMonitorInfo(monitor, ref info))
                monitors.Add((info.Monitor, info.Work));
            return true;
        }, 0);
        return monitors;
    }

    [StructLayout(LayoutKind.Sequential)]
    private record struct Rect(int Left, int Top, int Right, int Bottom);

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo
    {
        public int Size;
        public Rect Monitor;
        public Rect Work;
        public uint Flags;
    }

    private delegate bool MonitorEnumProc(nint monitor, nint dc, nint rect, nint data);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern nint FindWindowEx(nint parent, nint after, string className, string? title);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ShowWindow(nint window, int command);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsWindowVisible(nint window);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsWindow(nint window);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool EnumDisplayMonitors(nint dc, nint clip, MonitorEnumProc callback, nint data);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetMonitorInfo(nint monitor, ref MonitorInfo info);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SystemParametersInfo(uint action, uint parameter, ref Rect value, uint flags);
}
