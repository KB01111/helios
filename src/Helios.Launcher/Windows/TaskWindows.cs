using System.Runtime.InteropServices;
using System.Text;
using Helios.Library;

namespace Helios_Launcher.Windows;

/// <summary>An open app window the switcher can bring to the front.</summary>
/// <param name="Handle">The top-level window.</param>
/// <param name="Title">Its caption.</param>
/// <param name="IconSource">
/// What the shell draws the icon from: <c>shell:AppsFolder\&lt;AUMID&gt;</c> for packaged apps, otherwise the executable.
/// </param>
/// <param name="ProcessId">The owning process (for Store apps, the app inside ApplicationFrameHost).</param>
/// <param name="Minimized">Minimized windows have no live preview.</param>
internal sealed record TaskWindow(nint Handle, string Title, string? IconSource, uint ProcessId, bool Minimized, string? ProcessPath);

/// <summary>Lists, activates and closes top-level windows the way Alt+Tab does.</summary>
internal static class TaskWindows
{
    private const int GwlExStyle = -20;
    private const long WsExToolWindow = 0x80, WsExAppWindow = 0x40000, WsExNoActivate = 0x08000000;
    private const uint GaRootOwner = 3;
    private const int DwmwaCloaked = 14;
    private const uint ProcessQueryLimitedInformation = 0x1000;

    /// <summary>Open windows in Z order (most recently used first), skipping Helios's own surfaces.</summary>
    internal static List<TaskWindow> List(IReadOnlySet<nint> exclude, int limit = SwitcherPolicy.MaxItems,
        Func<TaskWindow, bool>? match = null)
    {
        var windows = new List<TaskWindow>();
        var title = new StringBuilder(512);
        var className = new StringBuilder(256);
        EnumWindows((window, _) =>
        {
            if (windows.Count >= limit)
                return false;
            if (exclude.Contains(window))
                return true;
            var facts = Describe(window, title, className);
            if (!SwitcherPolicy.IsCandidate(facts))
                return true;
            uint process = AppProcess(window, className.ToString());
            string? path = Foreground.ProcessPath(process);
            string? aumid = AppUserModelId(process);
            string? icon = aumid is not null ? @"shell:AppsFolder\" + aumid : path;
            var candidate = new TaskWindow(window, facts.Title!, icon, process, IsIconic(window), path);
            if (match is null || match(candidate))
                windows.Add(candidate);
            return true;
        }, 0);
        return windows;
    }

    /// <summary>What Alt+Tab looks at to decide whether it lists a window.</summary>
    internal static WindowFacts Describe(nint window) => Describe(window, new StringBuilder(512), new StringBuilder(256));

    private static WindowFacts Describe(nint window, StringBuilder title, StringBuilder className)
    {
        title.Clear();
        className.Clear();
        GetWindowText(window, title, title.Capacity);
        GetClassName(window, className, className.Capacity);
        long ex = GetWindowLongPtr(window, GwlExStyle).ToInt64();
        return new WindowFacts(
            IsWindowVisible(window),
            IsCloaked(window),
            OwnsAltTabSlot(window),
            (ex & WsExToolWindow) != 0,
            (ex & WsExAppWindow) != 0,
            (ex & WsExNoActivate) != 0,
            title.ToString(),
            className.ToString());
    }

    /// <summary>
    /// Brings a window forward. Helios holds the foreground while the switcher is open, so Windows allows the
    /// hand-off; the input-attach path covers the rare case where something else grabbed it meanwhile.
    /// </summary>
    internal static bool Activate(nint window)
    {
        if (!IsWindow(window))
            return false;
        if (IsIconic(window))
            ShowWindow(window, 9); // SW_RESTORE
        if (SetForegroundWindow(window) && GetForegroundWindow() == window)
            return true;
        Foreground.Take(window);
        if (GetForegroundWindow() == window)
            return true;
        SwitchToThisWindow(window, true);
        return GetForegroundWindow() == window;
    }

    /// <summary>Asks a window to close, as its close button would; the app may still ask to save.</summary>
    internal static bool Close(nint window) => Foreground.RequestClose(window);

    /// <summary>The window still exists and is on screen (not closed, hidden to the tray, or cloaked).</summary>
    internal static bool IsShowing(nint window) => IsWindow(window) && IsWindowVisible(window) && !IsCloaked(window);

    internal static bool IsSameWindow(TaskWindow expected)
    {
        if (!IsShowing(expected.Handle))
            return false;
        var className = new StringBuilder(256);
        GetClassName(expected.Handle, className, className.Capacity);
        uint process = AppProcess(expected.Handle, className.ToString());
        const string appFolder = @"shell:AppsFolder\";
        if (process != expected.ProcessId)
            return false;
        if (expected.IconSource?.StartsWith(appFolder, StringComparison.OrdinalIgnoreCase) == true)
            return string.Equals(expected.IconSource[appFolder.Length..], AppUserModelId(process), StringComparison.OrdinalIgnoreCase);
        // A recycled handle and PID would also need the same executable to pass.
        return expected.ProcessPath is null
            || string.Equals(Foreground.ProcessPath(process), expected.ProcessPath, StringComparison.OrdinalIgnoreCase);
    }

    // Raymond Chen's Alt+Tab rule: from the root owner, follow hidden last-active popups; the window that has no
    // hidden popup to follow (or whose popup is visible) owns the slot. Dialogs are listed through their owner.
    private static bool OwnsAltTabSlot(nint window)
    {
        nint walk = GetAncestor(window, GaRootOwner);
        if (walk == 0)
            walk = window;
        for (int depth = 0; depth < 32; depth++)
        {
            nint popup = GetLastActivePopup(walk);
            if (popup == walk || popup == 0 || IsWindowVisible(popup))
                break;
            walk = popup;
        }
        return walk == window;
    }

    internal static bool IsCloaked(nint window) =>
        DwmGetWindowAttribute(window, DwmwaCloaked, out int cloaked, sizeof(int)) == 0 && cloaked != 0;

    /// <summary>Store apps run inside ApplicationFrameHost; the app's own process owns the CoreWindow child.</summary>
    private static uint AppProcess(nint window, string className)
    {
        GetWindowThreadProcessId(window, out uint process);
        if (className != "ApplicationFrameWindow")
            return process;
        uint inner = process;
        EnumChildWindows(window, (child, _) =>
        {
            GetWindowThreadProcessId(child, out uint childProcess);
            if (childProcess == process)
                return true;
            inner = childProcess;
            return false;
        }, 0);
        return inner;
    }

    private static string? AppUserModelId(uint processId)
    {
        nint process = OpenProcess(ProcessQueryLimitedInformation, false, processId);
        if (process == 0)
            return null;
        try
        {
            int length = 256;
            var buffer = new StringBuilder(length);
            return GetApplicationUserModelId(process, ref length, buffer) == 0 && length > 1 ? buffer.ToString() : null;
        }
        finally
        {
            CloseHandle(process);
        }
    }

    private delegate bool EnumProc(nint window, nint data);

    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool EnumWindows(EnumProc proc, nint data);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool EnumChildWindows(nint parent, EnumProc proc, nint data);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(nint window, StringBuilder text, int count);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(nint window, StringBuilder text, int count);
    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")] private static extern nint GetWindowLongPtr(nint window, int index);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsWindowVisible(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsWindow(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool IsIconic(nint window);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool ShowWindow(nint window, int command);
    [DllImport("user32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool SetForegroundWindow(nint window);
    [DllImport("user32.dll")] private static extern nint GetForegroundWindow();
    [DllImport("user32.dll")] private static extern void SwitchToThisWindow(nint window, [MarshalAs(UnmanagedType.Bool)] bool altTab);
    [DllImport("user32.dll")] private static extern nint GetAncestor(nint window, uint flags);
    [DllImport("user32.dll")] private static extern nint GetLastActivePopup(nint window);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(nint window, out uint processId);
    [DllImport("dwmapi.dll")] private static extern int DwmGetWindowAttribute(nint window, int attribute, out int value, int size);
    [DllImport("kernel32.dll")] private static extern nint OpenProcess(uint access, [MarshalAs(UnmanagedType.Bool)] bool inherit, uint processId);
    [DllImport("kernel32.dll")][return: MarshalAs(UnmanagedType.Bool)] private static extern bool CloseHandle(nint handle);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern int GetApplicationUserModelId(nint process, ref int length, StringBuilder id);
}
