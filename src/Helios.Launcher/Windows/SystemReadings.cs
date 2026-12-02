using System.Net.NetworkInformation;
using System.Runtime.InteropServices;
using Helios.Library;

namespace Helios_Launcher.Windows;

/// <summary>One reading for the desktop's system monitor.</summary>
internal sealed record SystemReading(
    double CpuPercent,
    ulong MemoryUsed,
    ulong MemoryTotal,
    double DownloadPerSecond,
    double UploadPerSecond,
    long DiskUsed,
    long DiskTotal,
    TimeSpan Uptime);

/// <summary>
/// Samples CPU, memory, network and the system drive with plain Win32 and .NET calls: no performance-counter
/// queries, so a sample costs microseconds. The shell only samples while the desktop is on screen.
/// </summary>
internal sealed partial class SystemReadings
{
    private (ulong Idle, ulong Kernel, ulong User)? _cpu;
    // Per adapter, so an adapter that comes up (or back after a failed read) starts from its own counters instead of
    // adding its whole history to one sample.
    private Dictionary<string, (long Received, long Sent)> _adapters = [];
    private long _networkAt;

    internal SystemReading Sample()
    {
        double cpu = 0;
        if (GetSystemTimes(out ulong idle, out ulong kernel, out ulong user))
        {
            if (_cpu is { } previous)
                cpu = ShellWidgets.CpuPercent(previous.Idle, previous.Kernel, previous.User, idle, kernel, user);
            _cpu = (idle, kernel, user);
        }

        var memory = new MemoryStatus { Length = (uint)Marshal.SizeOf<MemoryStatus>() };
        bool memoryRead = GlobalMemoryStatusEx(ref memory);

        double down = 0, up = 0;
        if (TryNetworkBytes(out var adapters))
        {
            long now = Environment.TickCount64;
            if (_networkAt != 0)
            {
                var elapsed = TimeSpan.FromMilliseconds(now - _networkAt);
                foreach (var (id, current) in adapters)
                {
                    if (!_adapters.TryGetValue(id, out var last))
                        continue; // New to this sample: its baseline starts now.
                    down += ShellWidgets.Rate(last.Received, current.Received, elapsed);
                    up += ShellWidgets.Rate(last.Sent, current.Sent, elapsed);
                }
            }
            _adapters = adapters;
            _networkAt = now;
        }

        long diskUsed = 0, diskTotal = 0;
        try
        {
            var drive = new DriveInfo(Path.GetPathRoot(Environment.SystemDirectory) ?? "C:\\");
            if (drive.IsReady)
            {
                diskTotal = drive.TotalSize;
                diskUsed = drive.TotalSize - drive.TotalFreeSpace;
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException)
        {
        }

        return new SystemReading(cpu,
            memoryRead ? memory.TotalPhys - memory.AvailPhys : 0, memoryRead ? memory.TotalPhys : 0,
            down, up, diskUsed, diskTotal, TimeSpan.FromMilliseconds(Environment.TickCount64));
    }

    /// <summary>Bytes through each adapter that is up, except loopback and tunnels, keyed by adapter id.</summary>
    private static bool TryNetworkBytes(out Dictionary<string, (long Received, long Sent)> adapters)
    {
        adapters = [];
        try
        {
            foreach (var adapter in NetworkInterface.GetAllNetworkInterfaces())
            {
                if (adapter.OperationalStatus != OperationalStatus.Up
                    || adapter.NetworkInterfaceType is NetworkInterfaceType.Loopback or NetworkInterfaceType.Tunnel)
                    continue;
                var statistics = adapter.GetIPStatistics();
                adapters[adapter.Id] = (statistics.BytesReceived, statistics.BytesSent);
            }
        }
        catch (NetworkInformationException)
        {
            adapters = [];
            return false;
        }
        return true;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MemoryStatus
    {
        public uint Length, MemoryLoad;
        public ulong TotalPhys, AvailPhys, TotalPageFile, AvailPageFile, TotalVirtual, AvailVirtual, AvailExtendedVirtual;
    }

    [LibraryImport("kernel32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetSystemTimes(out ulong idle, out ulong kernel, out ulong user);

    [LibraryImport("kernel32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GlobalMemoryStatusEx(ref MemoryStatus status);
}
