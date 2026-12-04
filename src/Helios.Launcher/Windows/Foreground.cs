using System.Runtime.InteropServices;
using System.Text;
using Windows.Graphics;

namespace Helios_Launcher.Windows;

/// <summary>What is in front right now: the window, its process, and whether it fills its monitor like a game.</summary>
internal readonly record struct ForegroundWindow(nint Handle, uint ProcessId, string? ProcessPath, string Title, bool CoversMonitor, RectInt32 Monitor, double Scale);

internal static class Foreground
{
    private const uint ProcessQueryLimitedInformation = 0x1000;
    private const uint WmClose = 0x0010;

    internal static ForegroundWindow Read()
    {
        nint window = GetForegroundWindow();
        if (window == 0)
            return default;
        GetWindowThreadProcessId(window, out uint processId);
        string? path = ProcessPath(processId);

        var title = new StringBuilder(256);
        GetWindowText(window, title, title.Capacity);

        nint monitor = MonitorFromWindow(window, 2); // MONITOR_DEFAULTTONEAREST
        var info = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
        var bounds = default(RectInt32);
        bool covers = false;
        if (GetMonitorInfo(monitor, ref info))
        {
            var m = info.Monitor;
            bounds = new RectInt32(m.Left, m.Top, m.Right - m.Left, m.Bottom - m.Top);
            // Full screen and borderless games cover the whole monitor, taskbar included (the shared occlusion rule
            // with the maximized case left out: a maximized editor is not a game).
            var w = info.Work;
            covers = GetWindowRect(window, out var rect) && !IsDesktopWindow(window)
                && Helios.Library.DesktopFeel.Occluded((rect.Left, rect.Top, rect.Right, rect.Bottom), windowMaximized: false,
                    (m.Left, m.Top, m.Right, m.Bottom), (w.Left, w.Top, w.Right, w.Bottom), desktopMinimized: false);
        }
        double scale = GetDpiForMonitor(monitor, 0, out uint dpi, out _) == 0 && dpi > 0 ? dpi / 96.0 : 1;
        return new ForegroundWindow(window, processId, path, title.ToString(), covers, bounds, scale);
    }

    internal static string? ProcessPath(uint processId)
    {
        nint process = OpenProcess(ProcessQueryLimitedInformation, false, processId);
        if (process == 0)
            return null;
        try
        {
            var buffer = new StringBuilder(1024);
            int length = buffer.Capacity;
            return QueryFullProcessImageName(process, 0, buffer, ref length) ? buffer.ToString(0, length) : null;
        }
        finally
        {
            CloseHandle(process);
        }
    }

    /// <summary>
    /// Brings a Helios window to the front even though a game had the foreground. Windows only lets the
    /// foreground thread change the foreground, so Helios briefly shares its input state.
    /// </summary>
    internal static void Take(nint window)
    {
        nint current = GetForegroundWindow();
        uint foregroundThread = current == 0 ? 0 : GetWindowThreadProcessId(current, out _);
        uint thread = GetCurrentThreadId();
        bool attached = foregroundThread != 0 && foregroundThread != thread && AttachThreadInput(thread, foregroundThread, true);
        try
        {
            BringWindowToTop(window);
            SetForegroundWindow(window);
        }
        finally
        {
            if (attached)
                AttachThreadInput(thread, foregroundThread, false);
        }
    }

    /// <summary>Gives the foreground back to the game. Helios is in front at this point, so Windows allows it.</summary>
    internal static void Give(nint window)
    {
        if (window == 0 || !IsWindow(window))
            return;
        if (IsIconic(window))
            ShowWindow(window, 9); // SW_RESTORE
        SetForegroundWindow(window);
    }

    /// <summary>Asks a game window to close, as its own close button would. Games may still ask to save first.</summary>
    internal static bool RequestClose(nint window) => window != 0 && IsWindow(window) && PostMessage(window, WmClose, 0, 0);

    internal static bool IsAlive(nint window) => window != 0 && IsWindow(window);

    private static bool IsDesktopWindow(nint window) => window == GetShellWindow() || window == GetDesktopWindow();

    /// <summary>Win11 rounds top-level window corners; the overlay panel is flush with the screen edge.</summary>
    internal static void SquareCorners(nint window)
    {
        int preference = 1; // DWMWCP_DONOTROUND
        DwmSetWindowAttribute(window, 33, ref preference, sizeof(int));
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect
    {
        public int Left, Top, Right, Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo
    {
        public int Size;
        public Rect Monitor;
        public Rect Work;
        public uint Flags;
    }

    [DllImport("user32.dll")] private static extern nint GetForegroundWindow();
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(nint window, out uint processId);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(nint window, StringBuilder text, int count);
    [DllImport("user32.dll")] private static extern nint MonitorFromWindow(nint window, uint flags);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool GetMonitorInfo(nint monitor, ref MonitorInfo info);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool GetWindowRect(nint window, out Rect rect);
    [DllImport("user32.dll")] private static extern nint GetShellWindow();
    [DllImport("user32.dll")] private static extern nint GetDesktopWindow();
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool AttachThreadInput(uint attach, uint attachTo, [MarshalAs(UnmanagedType.Bool)] bool doAttach);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool BringWindowToTop(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool SetForegroundWindow(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsWindow(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsIconic(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool ShowWindow(nint window, int command);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool PostMessage(nint window, uint message, nint wParam, nint lParam);
    [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
    [DllImport("kernel32.dll")] private static extern nint OpenProcess(uint access, [MarshalAs(UnmanagedType.Bool)] bool inherit, uint processId);
    [DllImport("kernel32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool CloseHandle(nint handle);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)][return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool QueryFullProcessImageName(nint process, uint flags, StringBuilder name, ref int size);
    [DllImport("shcore.dll")] private static extern int GetDpiForMonitor(nint monitor, int type, out uint dpiX, out uint dpiY);
    [DllImport("dwmapi.dll")] private static extern int DwmSetWindowAttribute(nint window, int attribute, ref int value, int size);
}
