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
    private (long Received, long Sent, long At)? _network;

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
        if (TryNetworkBytes(out long received, out long sent))
        {
            long now = Environment.TickCount64;
            if (_network is { } last)
            {
                var elapsed = TimeSpan.FromMilliseconds(now - last.At);
                down = ShellWidgets.Rate(last.Received, received, elapsed);
                up = ShellWidgets.Rate(last.Sent, sent, elapsed);
            }
            _network = (received, sent, now);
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

    /// <summary>Bytes through every adapter that is up, except loopback and tunnels.</summary>
    private static bool TryNetworkBytes(out long received, out long sent)
    {
        received = sent = 0;
        try
        {
            foreach (var adapter in NetworkInterface.GetAllNetworkInterfaces())
            {
                if (adapter.OperationalStatus != OperationalStatus.Up
                    || adapter.NetworkInterfaceType is NetworkInterfaceType.Loopback or NetworkInterfaceType.Tunnel)
                    continue;
                var statistics = adapter.GetIPStatistics();
                received += statistics.BytesReceived;
                sent += statistics.BytesSent;
            }
        }
        catch (NetworkInformationException)
        {
            received = sent = 0;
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
