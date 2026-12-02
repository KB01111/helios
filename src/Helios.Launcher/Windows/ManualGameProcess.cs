using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace Helios_Launcher.Windows;

/// <summary>Follows a manual launcher's process tree without depending on which app has the foreground.</summary>
internal sealed class ManualGameProcess : IDisposable
{
    private Process _root;
    private readonly Dictionary<int, Process> _children = [];
    private long? _handoffStarted;
    private bool _rebound;
    private int? _lastGame;

    internal ManualGameProcess(Process root)
    {
        _root = root;
        // A Process obtained from a foreground PID does not hold a handle until it is requested.
        try { _ = root.SafeHandle; }
        catch (Exception error) when (error is InvalidOperationException or Win32Exception) { }
    }

    internal bool Update(uint foregroundPid, out uint sessionPid)
    {
        if (_rebound)
        {
            sessionPid = (uint)_root.Id;
            return IsRunning(_root);
        }

        DiscoverChildren();
        var foreground = _children.Values.FirstOrDefault(process => (uint)process.Id == foregroundPid && IsRunning(process));
        if (foreground is not null)
            _lastGame = foreground.Id;
        if (IsRunning(_root))
        {
            // When Helios (or another app) takes the foreground, the child last seen in front is still the game; only
            // a direct executable launch, which has no such child, falls back to the root process.
            var live = foreground ?? (_lastGame is { } last && _children.TryGetValue(last, out var child) && IsRunning(child) ? child : null);
            sessionPid = (uint)(live ?? _root).Id;
            return true;
        }

        // Look for the game window even when Helios or another app is in front.
        var game = foreground ?? _children.Values.FirstOrDefault(HasWindow);
        if (game is not null)
        {
            _children.Remove(game.Id);
            _root.Dispose();
            ClearChildren();
            _root = game;
            _rebound = true;
            sessionPid = (uint)game.Id;
            return true;
        }

        // A verified child can still be starting up. Bound this grace period for launchers with background helpers.
        _handoffStarted ??= Environment.TickCount64;
        sessionPid = 0;
        return Environment.TickCount64 - _handoffStarted < 90_000 && _children.Values.Any(IsRunning);
    }

    private void DiscoverChildren()
    {
        const uint processSnapshot = 2;
        using var snapshot = CreateToolhelp32Snapshot(processSnapshot, 0);
        if (snapshot.IsInvalid)
            return;

        var parents = new Dictionary<int, List<int>>();
        var entry = new ProcessEntry { Size = (uint)Marshal.SizeOf<ProcessEntry>() };
        for (bool more = Process32First(snapshot, ref entry); more; more = Process32Next(snapshot, ref entry))
        {
            if (!parents.TryGetValue(entry.ParentId, out var children))
                parents[entry.ParentId] = children = [];
            children.Add(entry.Id);
        }

        // Keep handles to known processes, including exited parents, so their PIDs cannot be reused during a handoff.
        var pending = new Queue<Process>(_children.Values);
        pending.Enqueue(_root);
        while (pending.TryDequeue(out var parent))
        {
            if (!parents.TryGetValue(parent.Id, out var children))
                continue;
            foreach (int pid in children)
            {
                if (pid == _root.Id || _children.ContainsKey(pid))
                    continue;
                var child = OpenChild(pid, parent);
                if (child is null)
                    continue;
                _children.Add(pid, child);
                pending.Enqueue(child);
            }
        }
    }

    private static Process? OpenChild(int pid, Process parent)
    {
        Process? child = null;
        try
        {
            child = Process.GetProcessById(pid);
            _ = child.SafeHandle;
            // A snapshot can contain older processes whose original parent happened to use the same PID.
            if (child.StartTime >= parent.StartTime)
                return child;
        }
        catch (Exception error) when (error is ArgumentException or InvalidOperationException or Win32Exception)
        {
            // It exited during the snapshot or cannot be inspected.
        }
        child?.Dispose();
        return null;
    }

    private static bool IsRunning(Process process)
    {
        try { return !process.HasExited; }
        catch (Exception error) when (error is InvalidOperationException or Win32Exception) { return false; }
    }

    private static bool HasWindow(Process process)
    {
        try
        {
            process.Refresh();
            return !process.HasExited && process.MainWindowHandle != 0;
        }
        catch (Exception error) when (error is InvalidOperationException or Win32Exception) { return false; }
    }

    public void Dispose()
    {
        _root.Dispose();
        ClearChildren();
    }

    private void ClearChildren()
    {
        foreach (var child in _children.Values)
            child.Dispose();
        _children.Clear();
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ProcessEntry
    {
        public uint Size, Usage;
        public int Id;
        public nuint DefaultHeap;
        public uint ModuleId, Threads;
        public int ParentId, BasePriority;
        public uint Flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        public string ExeFile;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern SafeFileHandle CreateToolhelp32Snapshot(uint flags, uint processId);

    [DllImport("kernel32.dll", EntryPoint = "Process32FirstW", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool Process32First(SafeFileHandle snapshot, ref ProcessEntry entry);

    [DllImport("kernel32.dll", EntryPoint = "Process32NextW", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool Process32Next(SafeFileHandle snapshot, ref ProcessEntry entry);
}
