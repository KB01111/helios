using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace Helios_Launcher.Windows;

/// <summary>
/// Explorer's taskbars while Helios stands in for the Windows desktop without Xbox mode (Helios mode's full-screen
/// route, and "Use Helios instead of the Windows desktop" on a PC without Xbox mode). The taskbars are hidden and
/// switched to auto-hide, so they reserve no space and an app opened from Helios maximizes over the whole screen as it
/// would under a shell with no taskbar. (Writing the work area directly does not last: Explorer recomputes it from the
/// registered app bars within a second.) Every way out puts both back: leaving Helios mode, closing Helios, process
/// exit, and the next start after a crash (the Helios mode session is stale then). Auto-hide is the one Explorer
/// setting touched, and its original value is recorded before it changes.
/// <para>
/// In a packaged build the hiding is done by <c>HeliosDesktop\helios-guard.exe</c> (native/shell/helios-guard), which
/// waits on this process: whatever ends Helios, including a fail-fast or Task Manager, the guard puts the taskbars and
/// their auto-hide state back within a moment. While Helios runs it also hides a taskbar that an Explorer restart or a display
/// change brought back. The in-process path below remains for development builds without the guard.
/// </para>
/// </summary>
internal static class ExplorerTaskbar
{
    private const int SwHide = 0, SwShowNoActivate = 8;
    private const uint AbmGetState = 4, AbmSetState = 10, AbsAutoHide = 0x1;
    /// <summary>helios-guard's exit code when another guard held the session mutex for its whole wait.</summary>
    private const int GuardExitBusy = 3;
    private const int GuardRetries = 3;

    private static readonly Lock Gate = new();
    private static readonly List<nint> HiddenBars = [];
    private static uint? _savedState;
    private static bool _exitHooked;
    private static Process? _guard;
    private static EventWaitHandle? _release;
    private static int _guardStarts, _guardRetries;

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

    /// <summary>Hides the primary and secondary taskbars and switches them to auto-hide so they reserve no space.</summary>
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
            _guardRetries = 0;
            if (GuardRunning || TryStartGuard())
                return;
            HideInProcess();
        }
    }

    /// <summary>The development path without the guard, and the fallback when the guard gives up. Call under the gate.</summary>
    private static void HideInProcess()
    {
        foreach (nint bar in TaskbarWindows())
        {
            if (HiddenBars.Contains(bar) || !IsWindowVisible(bar))
                continue;
            ShowWindowAsync(bar, SwHide);
            HiddenBars.Add(bar);
        }
        if (HiddenBars.Count > 0 && _savedState is null)
        {
            uint state = TaskbarState();
            if ((state & AbsAutoHide) == 0)
            {
                _savedState = state;
                SetTaskbarState(state | AbsAutoHide);
            }
        }
    }

    /// <summary>
    /// Shows the taskbars again and restores their auto-hide state. With <paramref name="any"/>, also shows taskbars another
    /// Helios process hid (a crash left them hidden), which this process has no record of. A record a killed guard left
    /// is always applied: it is the only copy of the original state.
    /// </summary>
    internal static void Restore(bool any = false)
    {
        if (Inspection.Enabled)
            return;
        lock (Gate)
        {
            StopGuard();
            RecoverAbandoned(); // Nothing to do while a guard still runs or when no record was left.
            foreach (nint bar in any ? [.. HiddenBars.Union(TaskbarWindows())] : HiddenBars)
            {
                if (IsWindow(bar) && !IsWindowVisible(bar))
                    ShowWindowAsync(bar, SwShowNoActivate);
            }
            HiddenBars.Clear();
            if (_savedState is { } original)
            {
                SetTaskbarState(original);
                _savedState = null;
            }
        }
    }

    /// <summary>
    /// Starts the guard for this process. It hides the taskbars itself; the record it writes lets
    /// <see cref="RecoverAbandoned"/> finish the job if the guard is killed too. Each guard gets its own release event,
    /// so a guard still finishing an earlier session keeps its signal and a new one never sees it.
    /// </summary>
    private static bool TryStartGuard()
    {
        if (!File.Exists(GuardPath))
            return false;
        EventWaitHandle? release = null;
        try
        {
            int pid = Environment.ProcessId;
            string name = $@"Local\HeliosTaskbarGuard.Release.{pid}.{++_guardStarts}";
            release = new EventWaitHandle(false, EventResetMode.ManualReset, name);
            var start = new ProcessStartInfo(GuardPath) { UseShellExecute = false, CreateNoWindow = true };
            start.ArgumentList.Add("--owner");
            start.ArgumentList.Add(pid.ToString(System.Globalization.CultureInfo.InvariantCulture));
            start.ArgumentList.Add("--record");
            start.ArgumentList.Add(RecordPath);
            start.ArgumentList.Add("--release");
            start.ArgumentList.Add(name);
            if (Process.Start(start) is not { } guard)
            {
                release.Dispose();
                return false;
            }
            guard.EnableRaisingEvents = true;
            guard.Exited += (_, _) => OnGuardExited(guard, release);
            _guard = guard;
            _release = release;
            return true;
        }
        catch (Exception error) when (error is IOException or InvalidOperationException or UnauthorizedAccessException
            or System.ComponentModel.Win32Exception or WaitHandleCannotBeOpenedException)
        {
            release?.Dispose();
            return false;
        }
    }

    /// <summary>
    /// A guard ended. Handled off the <c>Exited</c> callback: <see cref="Process"/> raises it under its own lock, which
    /// <see cref="StopGuard"/>'s wait also takes while this class's gate is held.
    /// </summary>
    private static void OnGuardExited(Process guard, EventWaitHandle release) =>
        ThreadPool.QueueUserWorkItem(_ => GuardEnded(guard, release));

    /// <summary>
    /// Its release event is closed only now, so a guard that had not opened it yet still saw the signal. If it was not
    /// asked to go, it gave up: after a busy exit (a guard of an earlier session was still restoring) start another;
    /// otherwise, or after a few tries, put back what it may have left and hide the taskbars in-process.
    /// </summary>
    private static void GuardEnded(Process guard, EventWaitHandle release)
    {
        lock (Gate)
        {
            release.Dispose();
            int code;
            try
            {
                code = guard.ExitCode;
            }
            catch (InvalidOperationException)
            {
                code = -1;
            }
            bool current = ReferenceEquals(_guard, guard);
            guard.Dispose();
            if (!current)
                return; // Released on purpose, or already replaced.
            _guard = null;
            _release = null;
            if (code == 0)
                return; // It restored on its own: the session is ending.
            if (code == GuardExitBusy && _guardRetries++ < GuardRetries && TryStartGuard())
                return;
            RecoverAbandoned();
            HideInProcess();
        }
    }

    /// <summary>
    /// Tells the guard to put everything back and waits briefly for it to finish (also on process exit, which cannot
    /// wait longer). A guard still busy after that keeps its own release signal until it exits.
    /// </summary>
    private static void StopGuard()
    {
        if (_guard is not { } guard)
            return;
        _guard = null;
        try
        {
            _release?.Set();
            if (!guard.HasExited)
                guard.WaitForExit(2000);
        }
        catch (InvalidOperationException)
        {
            // Already gone (ObjectDisposedException included).
        }
        _release = null; // Closed by OnGuardExited once this guard has gone.
    }

    /// <summary>
    /// Puts back the taskbar state a killed guard left in its record and shows the taskbars. Skipped while any guard
    /// runs: it owns them. A record that cannot be read now is kept for the next try; a damaged one is removed once the
    /// taskbars are shown.
    /// </summary>
    internal static void RecoverAbandoned()
    {
        if (Inspection.Enabled || GuardRunning)
            return;
        // Hold the guards' own mutex for the recovery: a guard holds it for as long as it runs, so owning it means none
        // runs, and one that starts meanwhile waits (it allows 3 s) instead of recording a state this then undoes.
        using var gate = new Mutex(false, GuardMutexName);
        bool owned;
        try
        {
            owned = gate.WaitOne(0);
        }
        catch (AbandonedMutexException)
        {
            owned = true; // A killed guard: exactly the case to recover from. Ownership passed to this thread.
        }
        if (!owned)
            return;
        try
        {
            RecoverRecord();
        }
        finally
        {
            gate.ReleaseMutex();
        }
    }

    private static void RecoverRecord()
    {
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
        bool read = true;
        try
        {
            using var document = JsonDocument.Parse(File.ReadAllText(path));
            if (ReadTaskbarState(document.RootElement) is { } original && TaskbarState() != original)
                SetTaskbarState(original);
        }
        catch (JsonException)
        {
            // Damaged: the original state is lost, but the taskbars still come back below.
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            read = false; // Locked for now (a scanner, a sync client): keep it for the next start.
        }
        foreach (nint bar in TaskbarWindows())
        {
            if (!IsWindowVisible(bar))
                ShowWindowAsync(bar, SwShowNoActivate);
        }
        if (!read)
            return;
        try
        {
            File.Delete(path);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
        }
    }

    /// <summary>The <c>taskbarState</c> of a guard record (native/shell/helios-guard/src/plan.rs), if it has a valid one.</summary>
    private static uint? ReadTaskbarState(JsonElement record) =>
        record.ValueKind == JsonValueKind.Object && record.TryGetProperty("taskbarState", out var value)
            && value.ValueKind == JsonValueKind.Number && value.TryGetUInt32(out uint state) && state <= 0x3 ? state : null;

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

    private static uint TaskbarState()
    {
        var data = new AppBarData { Size = Marshal.SizeOf<AppBarData>() };
        return (uint)SHAppBarMessage(AbmGetState, ref data);
    }

    private static void SetTaskbarState(uint state)
    {
        var data = new AppBarData
        {
            Size = Marshal.SizeOf<AppBarData>(),
            Window = FindWindowEx(0, 0, "Shell_TrayWnd", null),
            Param = (nint)state,
        };
        SHAppBarMessage(AbmSetState, ref data);
    }

    [StructLayout(LayoutKind.Sequential)]
    private record struct Rect(int Left, int Top, int Right, int Bottom);

    [StructLayout(LayoutKind.Sequential)]
    private struct AppBarData
    {
        public int Size;
        public nint Window;
        public uint CallbackMessage;
        public uint Edge;
        public Rect Bounds;
        public nint Param;
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern nint FindWindowEx(nint parent, nint after, string className, string? title);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ShowWindowAsync(nint window, int command);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsWindowVisible(nint window);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsWindow(nint window);

    [DllImport("shell32.dll")]
    private static extern nuint SHAppBarMessage(uint message, ref AppBarData data);
}
