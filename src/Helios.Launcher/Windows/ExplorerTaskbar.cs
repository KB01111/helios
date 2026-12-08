using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace Helios_Launcher.Windows;

/// <summary>
/// Explorer's taskbars while Helios stands in for the Windows desktop without Xbox mode (Helios mode's full-screen
/// route, and "Use Helios instead of the Windows desktop" on a PC without Xbox mode). The taskbars are hidden and each
/// monitor's work area is given back, so an app opened from Helios maximizes over the whole screen as it would under
/// a shell with no taskbar. Every way out shows them again: leaving Helios mode, closing Helios, process exit, and the
/// next start after a crash (the Helios mode session is stale then). Hiding is a window state, not a setting: nothing
/// is written to Explorer's configuration.
/// <para>
/// In a packaged build the hiding is done by <c>HeliosDesktop\helios-guard.exe</c> (native/shell/helios-guard), which
/// waits on this process: whatever ends Helios, including a fail-fast or Task Manager, the guard puts the taskbars and
/// work areas back within a moment. While Helios runs it also hides a taskbar that an Explorer restart or a display
/// change brought back. The in-process path below remains for development builds without the guard.
/// </para>
/// </summary>
internal static class ExplorerTaskbar
{
    private const int SwHide = 0, SwShowNoActivate = 8;
    private const uint SpiSetWorkArea = 0x002F, SpifSendChange = 0x0002;

    private static readonly Lock Gate = new();
    private static readonly List<nint> HiddenBars = [];
    private static readonly List<(Rect Monitor, Rect Work)> SavedWorkAreas = [];
    private static bool _exitHooked;
    private static Process? _guard;
    private static EventWaitHandle? _release;

    private const string GuardMutexName = @"Local\HeliosTaskbarGuard";
    internal const string RecordFileName = "taskbar-guard.json";

    private static string GuardPath => Path.Combine(AppContext.BaseDirectory, "HeliosDesktop", "helios-guard.exe");

    private static string RecordPath => Path.Combine(MainWindow.GetDataDirectory(), RecordFileName);

    internal static bool IsHidden
    {
        get
        {
            lock (Gate)
                return HiddenBars.Count > 0 || GuardRunning;
        }
    }

    private static bool GuardRunning
    {
        get
        {
            try
            {
                return _guard is { HasExited: false };
            }
            catch (InvalidOperationException)
            {
                return false;
            }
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
            if (GuardRunning || TryStartGuard())
                return;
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
            StopGuard();
            if (any)
                RecoverAbandoned();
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

    /// <summary>
    /// Starts the guard for this process. It hides the taskbars itself; the record it writes lets
    /// <see cref="RecoverAbandoned"/> finish the job if the guard is killed too.
    /// </summary>
    private static bool TryStartGuard()
    {
        if (!File.Exists(GuardPath))
            return false;
        try
        {
            int pid = Environment.ProcessId;
            _release ??= new EventWaitHandle(false, EventResetMode.ManualReset, $@"Local\HeliosTaskbarGuard.Release.{pid}");
            _release.Reset();
            var start = new ProcessStartInfo(GuardPath) { UseShellExecute = false, CreateNoWindow = true };
            start.ArgumentList.Add("--owner");
            start.ArgumentList.Add(pid.ToString(System.Globalization.CultureInfo.InvariantCulture));
            start.ArgumentList.Add("--record");
            start.ArgumentList.Add(RecordPath);
            _guard = Process.Start(start);
            return _guard is not null;
        }
        catch (Exception error) when (error is IOException or InvalidOperationException or UnauthorizedAccessException
            or System.ComponentModel.Win32Exception or WaitHandleCannotBeOpenedException)
        {
            _guard = null;
            return false;
        }
    }

    /// <summary>Tells the guard to put everything back and waits briefly for it to finish.</summary>
    private static void StopGuard()
    {
        if (_guard is not { } guard)
            return;
        try
        {
            _release?.Set();
            if (!guard.HasExited)
                guard.WaitForExit(2000);
        }
        catch (InvalidOperationException)
        {
            // Already gone.
        }
        guard.Dispose();
        _guard = null;
    }

    /// <summary>
    /// Applies the work areas a killed guard left in its record. Skipped while any guard runs: it owns them.
    /// </summary>
    internal static void RecoverAbandoned()
    {
        if (Inspection.Enabled || GuardRunning)
            return;
        if (Mutex.TryOpenExisting(GuardMutexName, out var running))
        {
            running.Dispose();
            return;
        }
        string path;
        try
        {
            path = RecordPath;
            if (!File.Exists(path))
                return;
        }
        catch (IOException)
        {
            return;
        }
        // A record that cannot be read right now (a sharing violation, a scanner holding it) is kept: it holds the
        // original work areas, and the next start can still apply them. Only a record that is read, or is damaged
        // beyond reading, is deleted.
        string text;
        try
        {
            text = File.ReadAllText(path);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            ShowHiddenTaskbars();
            return;
        }
        try
        {
            using var document = JsonDocument.Parse(text);
            var currentMonitors = new HashSet<Rect>(EnumMonitors().Select(m => m.Monitor));
            if (document.RootElement.TryGetProperty("workAreas", out var areas) && areas.ValueKind == JsonValueKind.Array)
            {
                foreach (var area in areas.EnumerateArray())
                {
                    if (ReadRect(area, "monitor") is not { } monitor || ReadRect(area, "work") is not { } work
                        || !currentMonitors.Contains(monitor) || work.Right <= work.Left || work.Bottom <= work.Top)
                        continue;
                    SystemParametersInfo(SpiSetWorkArea, 0, ref work, SpifSendChange);
                }
            }
        }
        catch (JsonException)
        {
            // Damaged beyond reading: there are no originals to apply, but the taskbars below still come back.
        }
        ShowHiddenTaskbars();
        try
        {
            File.Delete(path);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
        }
    }

    private static void ShowHiddenTaskbars()
    {
        foreach (nint bar in TaskbarWindows())
        {
            if (!IsWindowVisible(bar))
                ShowWindow(bar, SwShowNoActivate);
        }
    }

    private static Rect? ReadRect(JsonElement element, string name)
    {
        if (!element.TryGetProperty(name, out var value) || value.ValueKind != JsonValueKind.Array || value.GetArrayLength() != 4)
            return null;
        Span<int> v = stackalloc int[4];
        int i = 0;
        foreach (var item in value.EnumerateArray())
        {
            if (!item.TryGetInt32(out v[i++]))
                return null;
        }
        return new Rect(v[0], v[1], v[2], v[3]);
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
