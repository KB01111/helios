using System.Diagnostics;
using System.Runtime.InteropServices;
using Helios.Library;

namespace Helios_Launcher.Windows;

/// <summary>
/// Explorer's taskbar while Helios stands in for the Windows desktop without Xbox mode (Helios mode's full-screen
/// route, and "Use Helios instead of the Windows desktop" on a PC without Xbox mode). The primary taskbar is hidden and
/// switched to auto-hide, so it reserves no space and an app opened from Helios maximizes over the whole screen as it
/// would under a shell with no taskbar. (Writing the work area directly does not last: Explorer recomputes it from the
/// registered app bars within a second.) Every way out puts it back: leaving Helios mode, closing Helios, process
/// exit, and the next start after a crash.
/// <para>
/// In a packaged build the takeover belongs to <c>HeliosDesktop\helios-guard.exe</c> (native/shell/helios-guard), started
/// as <c>--kind hub</c>. It journals every step before changing Explorer, confirms the takeover through the ack event
/// only once Windows reports it, and waits on this process: whatever ends Helios, including a fail-fast or Task
/// Manager, the guard restores within a moment. It refuses while Helios Desktop's takeover is live (the two never share
/// the taskbar), and a guard that fails is never replaced by hiding in-process: a failed handoff returns to Windows
/// (<see cref="TaskbarTakeover.OnGuardExit"/>). The in-process path below remains only for development builds without
/// the guard.
/// </para>
/// </summary>
internal static class ExplorerTaskbar
{
    private const int SwHide = 0, SwShowNoActivate = 8;
    private const uint AbmGetState = 4, AbmSetState = 10;

    private static readonly Lock Gate = new();
    private static readonly List<nint> HiddenBars = [];
    private static uint? _savedState;
    private static bool _exitHooked;
    private static Process? _guard;
    private static EventWaitHandle? _release;
    private static int _guardStarts, _guardRetries;

    private const string GuardMutexName = @"Local\HeliosTaskbarGuard";
    internal const string RecordFileName = "taskbar-guard.json";
    internal const string RecoveredFileName = "taskbar-recovered.json";

    private static string GuardPath => Path.Combine(AppContext.BaseDirectory, "HeliosDesktop", "helios-guard.exe");

    private static string RecordPath => Path.Combine(MainWindow.GetDataDirectory(), RecordFileName);

    /// <summary>
    /// The guard ended on its own and the hub should act (<see cref="GuardStopReaction.LeaveHeliosMode"/> after Helios
    /// Recovery). Raised on a thread-pool thread.
    /// </summary>
    internal static event Action<GuardStopReaction>? GuardStopped;

    /// <summary>The takeover was confirmed by the guard (Windows reported the result). Raised on a thread-pool thread.</summary>
    internal static event Action? Confirmed;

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

    /// <summary>Hides the primary taskbar and switches it to auto-hide so it reserves no space.</summary>
    private static FileSystemWatcher? _recoveryWatcher;

    /// <summary>
    /// Helios Recovery writes taskbar-recovered.json beside the record. The hub's own guard reports that as its exit
    /// code, but when it has none (it stepped aside because Helios Desktop owned the taskbar), the marker is the only
    /// sign: Helios mode is left either way.
    /// </summary>
    private static void WatchRecovery()
    {
        try
        {
            string folder = Path.GetDirectoryName(RecordPath)!;
            Directory.CreateDirectory(folder);
            _recoveryWatcher = new FileSystemWatcher(folder, RecoveredFileName)
            {
                NotifyFilter = NotifyFilters.LastWrite | NotifyFilters.FileName | NotifyFilters.CreationTime,
            };
            FileSystemEventHandler recovered = (_, _) =>
            {
                if (!GuardRunning)
                    GuardStopped?.Invoke(GuardStopReaction.LeaveHeliosMode);
            };
            _recoveryWatcher.Created += recovered;
            _recoveryWatcher.Changed += recovered;
            _recoveryWatcher.EnableRaisingEvents = true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException)
        {
            _recoveryWatcher = null;
        }
    }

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
                WatchRecovery();
            }
            _guardRetries = 0;
            if (GuardRunning)
                return;
            if (File.Exists(GuardPath))
            {
                // A guard that cannot even start is a failed handoff: Windows keeps its taskbar.
                TryStartGuard();
                return;
            }
            HideInProcess();
        }
    }

    /// <summary>The development path without the guard. Call under the gate.</summary>
    private static void HideInProcess()
    {
        foreach (nint bar in TaskbarWindows().Take(1)) // The primary taskbar only: other displays keep theirs.
        {
            if (HiddenBars.Contains(bar) || !IsWindowVisible(bar))
                continue;
            ShowWindowAsync(bar, SwHide);
            HiddenBars.Add(bar);
        }
        if (HiddenBars.Count > 0 && _savedState is null && TaskbarTakeover.TakeoverState(TaskbarState()) is { } target)
        {
            _savedState = TaskbarState();
            SetTaskbarState(target);
        }
    }

    /// <summary>
    /// Shows the taskbar again and restores its auto-hide state. With <paramref name="any"/>, also shows taskbars another
    /// Helios process hid (a crash left them hidden), but only while no guard holds the session: a live guard (Helios
    /// Desktop's, for instance) owns them.
    /// </summary>
    internal static void Restore(bool any = false)
    {
        if (Inspection.Enabled)
            return;
        lock (Gate)
        {
            StopGuard();
            RecoverAbandoned(); // Nothing to do while a guard still runs or when no record was left.
            bool sweep = any && !GuardSessionBusy();
            foreach (nint bar in sweep ? [.. HiddenBars.Union(TaskbarWindows())] : HiddenBars)
            {
                if (IsWindow(bar) && !IsWindowVisible(bar))
                    ShowWindowAsync(bar, SwShowNoActivate);
            }
            HiddenBars.Clear();
            if (_savedState is { } original)
            {
                if (TaskbarTakeover.RestoreState(original, TaskbarTakeover.TakeoverState(original), TaskbarState()) is { } state)
                    SetTaskbarState(state);
                _savedState = null;
            }
        }
    }

    /// <summary>
    /// Starts the guard for this process. It hides the taskbar itself and confirms through the ack event; the record it
    /// writes lets <see cref="RecoverAbandoned"/> finish the job if the guard is killed too. Each guard gets its own
    /// events, so a guard still finishing an earlier session keeps its signal and a new one never sees it.
    /// </summary>
    private static bool TryStartGuard()
    {
        EventWaitHandle? release = null, ack = null;
        try
        {
            int pid = Environment.ProcessId;
            int start = ++_guardStarts;
            string name = $@"Local\HeliosTaskbarGuard.Release.{pid}.{start}";
            string ackName = $@"Local\HeliosTaskbarGuard.Ack.{pid}.{start}";
            release = new EventWaitHandle(false, EventResetMode.ManualReset, name);
            ack = new EventWaitHandle(false, EventResetMode.ManualReset, ackName);
            var info = new ProcessStartInfo(GuardPath) { UseShellExecute = false, CreateNoWindow = true };
            foreach (string argument in new[] { "--owner", pid.ToString(System.Globalization.CultureInfo.InvariantCulture),
                         "--kind", "hub", "--record", RecordPath, "--release", name, "--ack", ackName })
                info.ArgumentList.Add(argument);
            if (Process.Start(info) is not { } guard)
            {
                release.Dispose();
                ack.Dispose();
                return false;
            }
            guard.EnableRaisingEvents = true;
            guard.Exited += (_, _) => OnGuardExited(guard, release);
            _guard = guard;
            _release = release;
            WatchAck(ack, guard);
            return true;
        }
        catch (Exception error) when (error is IOException or InvalidOperationException or UnauthorizedAccessException
            or System.ComponentModel.Win32Exception or WaitHandleCannotBeOpenedException)
        {
            release?.Dispose();
            ack?.Dispose();
            return false;
        }
    }

    /// <summary>Waits off the UI thread for the guard's confirmation, bounded; no ack in time releases the guard.</summary>
    private static void WatchAck(EventWaitHandle ack, Process guard) => ThreadPool.QueueUserWorkItem(_ =>
    {
        using (ack)
        {
            if (ack.WaitOne(TimeSpan.FromSeconds(10)))
            {
                Confirmed?.Invoke();
                return;
            }
        }
        lock (Gate)
        {
            if (ReferenceEquals(_guard, guard))
                StopGuard(); // It restores Windows; its exit is then expected.
        }
    });

    /// <summary>
    /// A guard ended. Handled off the <c>Exited</c> callback: <see cref="Process"/> raises it under its own lock, which
    /// <see cref="StopGuard"/>'s wait also takes while this class's gate is held.
    /// </summary>
    private static void OnGuardExited(Process guard, EventWaitHandle release) =>
        ThreadPool.QueueUserWorkItem(_ => GuardEnded(guard, release));

    /// <summary>
    /// Its release event is closed only now, so a guard that had not opened it yet still saw the signal. What happens
    /// next follows its exit code (<see cref="TaskbarTakeover.OnGuardExit"/>).
    /// </summary>
    private static void GuardEnded(Process guard, EventWaitHandle release)
    {
        GuardStopReaction reaction;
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
            if (current)
            {
                _guard = null;
                _release = null;
            }
            reaction = TaskbarTakeover.OnGuardExit(code, asked: !current, _guardRetries);
            switch (reaction)
            {
                case GuardStopReaction.RetryGuard:
                    _guardRetries++;
                    if (TryStartGuard())
                        return;
                    reaction = GuardStopReaction.ReturnToWindows;
                    goto case GuardStopReaction.ReturnToWindows;
                case GuardStopReaction.ReturnToWindows:
                    RecoverWithGuard(onlyStale: false);
                    break;
            }
        }
        if (reaction != GuardStopReaction.None)
            GuardStopped?.Invoke(reaction);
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

    /// <summary>True while some guard (this hub's, or Helios Desktop's) holds the session.</summary>
    private static bool GuardSessionBusy()
    {
        using var gate = new Mutex(false, GuardMutexName);
        try
        {
            if (!gate.WaitOne(0))
                return true;
        }
        catch (AbandonedMutexException)
        {
            // A killed guard: ownership passed to this thread, and nobody holds the session.
        }
        gate.ReleaseMutex();
        return false;
    }

    /// <summary>
    /// Puts back a takeover nobody looks after any more (a guard killed along with its owner). In a packaged build the
    /// guard does it (<c>helios-guard --recover --only-stale</c>): it recognises live owners by process start time and
    /// keeps a taskbar setting the user changed since. Development builds use the record directly.
    /// </summary>
    internal static void RecoverAbandoned()
    {
        if (Inspection.Enabled || GuardRunning)
            return;
        if (File.Exists(GuardPath))
        {
            RecoverWithGuard(onlyStale: true);
            return;
        }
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

    /// <summary>Runs <c>helios-guard --recover --quiet</c> on a worker; it verifies the restore before removing the record.</summary>
    private static void RecoverWithGuard(bool onlyStale)
    {
        string guard = GuardPath, record;
        try
        {
            record = RecordPath;
            if (!File.Exists(guard) || !File.Exists(record))
                return;
        }
        catch (IOException)
        {
            return;
        }
        ThreadPool.QueueUserWorkItem(_ =>
        {
            try
            {
                var info = new ProcessStartInfo(guard) { UseShellExecute = false, CreateNoWindow = true };
                // After the hub's own guard failed, --kind hub: never release Helios Desktop's live takeover. A stale-only
                // check at start restores whichever owner's record was abandoned (Desktop's too); the guard leaves a
                // live one alone.
                string[] arguments = onlyStale
                    ? ["--recover", "--quiet", "--record", record, "--only-stale"]
                    : ["--recover", "--quiet", "--kind", "hub", "--record", record, "--no-marker"];
                foreach (string argument in arguments)
                    info.ArgumentList.Add(argument);
                using var process = Process.Start(info);
                process?.WaitForExit(40_000);
            }
            catch (Exception error) when (error is IOException or InvalidOperationException or UnauthorizedAccessException
                or System.ComponentModel.Win32Exception)
            {
            }
        });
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
            if (TaskbarTakeover.ReadRecord(File.ReadAllText(path)) is { } record
                && TaskbarTakeover.RestoreState(record.TaskbarState, record.AppliedState, TaskbarState()) is { } original)
                SetTaskbarState(original);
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

    private static List<nint> TaskbarWindows()
    {
        var bars = new List<nint>();
        if (ExplorerTray() is var primary and not 0)
            bars.Add(primary);
        nint secondary = 0;
        while ((secondary = FindWindowEx(0, secondary, "Shell_SecondaryTrayWnd", null)) != 0)
            bars.Add(secondary);
        return bars;
    }

    /// <summary>
    /// Explorer's primary taskbar. Helios Desktop's tray window has the same class while it collects the apps'
    /// notification icons, and carries the <c>HeliosTrayHost</c> property so it is skipped here.
    /// </summary>
    private static nint ExplorerTray()
    {
        nint after = 0;
        for (var i = 0; i < 16; i++)
        {
            var next = FindWindowEx(0, after, "Shell_TrayWnd", null);
            if (next == 0)
                return 0;
            if (GetProp(next, "HeliosTrayHost") == 0)
                return next;
            after = next;
        }
        return 0;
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
            Window = ExplorerTray(),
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

    [DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "GetPropW")]
    private static extern nint GetProp(nint window, string name);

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
