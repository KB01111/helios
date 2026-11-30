using System.Runtime.InteropServices;
using Microsoft.Win32;

namespace Helios_Launcher.Windows;

/// <summary>
/// HDR on the PC's displays, through the documented DisplayConfig API (the same switch as Settings > Display > HDR),
/// and the Windows Auto HDR setting, which upgrades DirectX 11 and 12 games to HDR while HDR is on.
/// Windows composes Helios's own SDR interface at the SDR content brightness in HDR mode, so Helios needs no changes
/// to look right; HDR matters for the games it launches.
/// </summary>
internal static class HdrDisplay
{
    /// <summary>What the active displays support and use. <see cref="SdrWhiteNits"/> is 0 when no display is in HDR.</summary>
    internal readonly record struct State(int Displays, int HdrCapable, int HdrOn, double SdrWhiteNits)
    {
        internal bool Supported => HdrCapable > 0;
        /// <summary>Every HDR-capable display is in HDR.</summary>
        internal bool On => HdrCapable > 0 && HdrOn >= HdrCapable;
    }

    private const uint OnlyActivePaths = 2;
    private const uint GetSdrWhiteLevel = 11;
    private const uint GetAdvancedColorInfo2 = 15;
    private const uint SetHdrStateType = 16;
    private const uint HdrSupportedBit = 1 << 4;
    private const uint HdrUserEnabledBit = 1 << 5;
    private const uint ColorModeHdr = 2;

    /// <summary>Reads the HDR state of every active display. Never throws; an unreadable setup reports no HDR.</summary>
    internal static State Read()
    {
        int displays = 0, capable = 0, on = 0;
        double white = 0;
        foreach (var target in Targets())
        {
            displays++;
            var info = new AdvancedColorInfo2 { Header = Header(GetAdvancedColorInfo2, Marshal.SizeOf<AdvancedColorInfo2>(), target) };
            if (DisplayConfigGetDeviceInfo(ref info) != 0 || (info.Value & HdrSupportedBit) == 0)
                continue;
            capable++;
            if (info.ActiveColorMode != ColorModeHdr && (info.Value & HdrUserEnabledBit) == 0)
                continue;
            on++;
            var level = new SdrWhiteLevel { Header = Header(GetSdrWhiteLevel, Marshal.SizeOf<SdrWhiteLevel>(), target) };
            if (DisplayConfigGetDeviceInfo(ref level) == 0 && level.Level > 0)
                white = Math.Max(white, level.Level / 1000.0 * 80); // Reported in multiples of 80 nits, times 1000.
        }
        return new State(displays, capable, on, white);
    }

    /// <summary>Turns HDR on or off on every HDR-capable display. Returns how many displays changed.</summary>
    internal static int Set(bool enabled)
    {
        int changed = 0;
        foreach (var target in Targets())
        {
            var info = new AdvancedColorInfo2 { Header = Header(GetAdvancedColorInfo2, Marshal.SizeOf<AdvancedColorInfo2>(), target) };
            if (DisplayConfigGetDeviceInfo(ref info) != 0 || (info.Value & HdrSupportedBit) == 0)
                continue;
            bool current = info.ActiveColorMode == ColorModeHdr || (info.Value & HdrUserEnabledBit) != 0;
            if (current == enabled)
                continue;
            var state = new SetHdrState { Header = Header(SetHdrStateType, Marshal.SizeOf<SetHdrState>(), target), Value = enabled ? 1u : 0u };
            if (DisplayConfigSetDeviceInfo(ref state) == 0)
                changed++;
        }
        return changed;
    }

    /// <summary>
    /// The Windows Auto HDR switch (Settings > Display > HDR > Auto HDR), stored per user by DirectX. Read only:
    /// Helios opens that settings page rather than editing a value whose format Windows does not document.
    /// </summary>
    internal static bool AutoHdrEnabled()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\DirectX\UserGpuPreferences");
            return Helios.Library.HdrSettings.AutoHdrEnabled(key?.GetValue("DirectXUserGlobalSettings") as string);
        }
        catch (Exception error) when (error is System.Security.SecurityException or UnauthorizedAccessException or IOException)
        {
            return false;
        }
    }

    private static List<(Luid Adapter, uint Id)> Targets()
    {
        var targets = new List<(Luid, uint)>();
        try
        {
            // The configuration can change between the two calls (a display plugged in); retry once on that.
            for (int attempt = 0; attempt < 2; attempt++)
            {
                if (GetDisplayConfigBufferSizes(OnlyActivePaths, out uint pathCount, out uint modeCount) != 0)
                    return targets;
                var paths = new PathInfo[pathCount];
                var modes = new ModeInfo[modeCount];
                int result = QueryDisplayConfig(OnlyActivePaths, ref pathCount, paths, ref modeCount, modes, 0);
                if (result == ErrorInsufficientBuffer)
                    continue;
                if (result != 0)
                    return targets;
                for (int index = 0; index < pathCount; index++)
                {
                    var target = (paths[index].Target.AdapterId, paths[index].Target.Id);
                    if (!targets.Contains(target))
                        targets.Add(target);
                }
                return targets;
            }
        }
        catch (Exception error) when (error is EntryPointNotFoundException or DllNotFoundException)
        {
        }
        return targets;
    }

    private const int ErrorInsufficientBuffer = 122;

    private static DeviceInfoHeader Header(uint type, int size, (Luid Adapter, uint Id) target) =>
        new() { Type = type, Size = (uint)size, AdapterId = target.Adapter, Id = target.Id };

    [StructLayout(LayoutKind.Sequential)]
    private struct Luid : IEquatable<Luid>
    {
        public uint LowPart;
        public int HighPart;
        public readonly bool Equals(Luid other) => LowPart == other.LowPart && HighPart == other.HighPart;
        public override readonly bool Equals(object? obj) => obj is Luid other && Equals(other);
        public override readonly int GetHashCode() => HashCode.Combine(LowPart, HighPart);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PathSourceInfo
    {
        public Luid AdapterId;
        public uint Id, ModeInfoIdx, StatusFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PathTargetInfo
    {
        public Luid AdapterId;
        public uint Id, ModeInfoIdx, OutputTechnology, Rotation, Scaling, RefreshNumerator, RefreshDenominator, ScanLineOrdering;
        public int TargetAvailable;
        public uint StatusFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PathInfo
    {
        public PathSourceInfo Source;
        public PathTargetInfo Target;
        public uint Flags;
    }

    /// <summary>DISPLAYCONFIG_MODE_INFO; only its size matters here.</summary>
    [StructLayout(LayoutKind.Sequential, Size = 64)]
    private struct ModeInfo
    {
        public uint InfoType, Id;
        public Luid AdapterId;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DeviceInfoHeader
    {
        public uint Type, Size;
        public Luid AdapterId;
        public uint Id;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct AdvancedColorInfo2
    {
        public DeviceInfoHeader Header;
        public uint Value, ColorEncoding, BitsPerColorChannel, ActiveColorMode;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct SetHdrState
    {
        public DeviceInfoHeader Header;
        public uint Value;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct SdrWhiteLevel
    {
        public DeviceInfoHeader Header;
        public uint Level;
    }

    [DllImport("user32.dll")]
    private static extern int GetDisplayConfigBufferSizes(uint flags, out uint pathCount, out uint modeCount);

    [DllImport("user32.dll")]
    private static extern int QueryDisplayConfig(uint flags, ref uint pathCount, [Out] PathInfo[] paths, ref uint modeCount,
        [Out] ModeInfo[] modes, nint topology);

    [DllImport("user32.dll")]
    private static extern int DisplayConfigGetDeviceInfo(ref AdvancedColorInfo2 info);

    [DllImport("user32.dll")]
    private static extern int DisplayConfigGetDeviceInfo(ref SdrWhiteLevel info);

    [DllImport("user32.dll")]
    private static extern int DisplayConfigSetDeviceInfo(ref SetHdrState info);
}
