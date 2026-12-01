using System.Runtime.InteropServices;

namespace Helios_Launcher.Windows;

/// <summary>What Windows actually applied. Both calls can fail (older builds, policy), so callers check.</summary>
internal readonly record struct ProcessModeResult(bool EcoQoS, bool Priority, int Error)
{
    internal bool Verified => EcoQoS && Priority;
}

/// <summary>
/// Puts Helios into Windows efficiency mode while a game or another app has the foreground. As the Xbox mode home,
/// Helios stays resident for the whole session, so it should not compete with the game for CPU, power or memory.
/// Only Helios's own process is changed; game priorities and affinities are never touched.
/// </summary>
internal static partial class ProcessMode
{
    private const int ProcessPowerThrottling = 4;
    private const uint PowerThrottlingCurrentVersion = 1;
    private const uint PowerThrottlingExecutionSpeed = 1;
    private const uint NormalPriorityClass = 0x20;
    private const uint BelowNormalPriorityClass = 0x4000;

    internal static bool IsBackground { get; private set; }

    internal static ProcessModeResult SetBackground(bool background)
    {
        if (IsBackground == background)
            return new(true, true, 0);
        IsBackground = background;
        nint process = GetCurrentProcess();
        // EcoQoS: Windows schedules the process on efficient cores at lower clocks (Task Manager "Efficiency mode").
        var state = new PowerThrottlingState
        {
            Version = PowerThrottlingCurrentVersion,
            ControlMask = PowerThrottlingExecutionSpeed,
            StateMask = background ? PowerThrottlingExecutionSpeed : 0,
        };
        bool ecoQoS = SetProcessInformation(process, ProcessPowerThrottling, ref state, (uint)Marshal.SizeOf<PowerThrottlingState>());
        int error = ecoQoS ? 0 : Marshal.GetLastPInvokeError();
        uint wanted = background ? BelowNormalPriorityClass : NormalPriorityClass;
        bool priority = SetPriorityClass(process, wanted) && GetPriorityClass(process) == wanted;
        if (!priority && error == 0)
            error = Marshal.GetLastPInvokeError();
        return new(ecoQoS, priority, error);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PowerThrottlingState
    {
        public uint Version;
        public uint ControlMask;
        public uint StateMask;
    }

    [LibraryImport("kernel32.dll")]
    private static partial nint GetCurrentProcess();

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetProcessInformation(nint process, int informationClass, ref PowerThrottlingState information, uint size);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetPriorityClass(nint process, uint priorityClass);

    [LibraryImport("kernel32.dll", SetLastError = true)]
    private static partial uint GetPriorityClass(nint process);
}
