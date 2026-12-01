using System.Runtime.InteropServices;
using Helios.Library;
using Windows.Devices.Radios;

namespace Helios_Launcher.Windows;

/// <summary>The radios the Control Center can switch. Airplane mode is every one of them off.</summary>
internal sealed record RadioSnapshot(RadioState? WiFi, RadioState? Bluetooth)
{
    internal bool AirplaneMode => WiFi is not RadioState.On && Bluetooth is not RadioState.On && (WiFi ?? Bluetooth) is not null;
}

/// <summary>
/// System controls the Xbox mode shell needs because Windows' own quick settings are not there: radios, the power
/// mode, keeping the PC awake and locking it.
/// </summary>
internal static partial class SessionControls
{
    // ---- Radios (Windows.Devices.Radios; the package declares the radios capability) ----

    internal static async Task<RadioSnapshot> ReadRadiosAsync()
    {
        var radios = await RadiosAsync();
        return new RadioSnapshot(
            radios.FirstOrDefault(radio => radio.Kind == RadioKind.WiFi)?.State,
            radios.FirstOrDefault(radio => radio.Kind == RadioKind.Bluetooth)?.State);
    }

    /// <summary>Turns radios of one kind (or every kind, for airplane mode) on or off. False when Windows refused.</summary>
    internal static async Task<bool> SetRadiosAsync(RadioKind? kind, bool on)
    {
        bool all = true;
        foreach (var radio in await RadiosAsync())
        {
            if (kind is { } only && radio.Kind != only)
                continue;
            if (radio.Kind is not (RadioKind.WiFi or RadioKind.Bluetooth or RadioKind.MobileBroadband))
                continue;
            var result = await radio.SetStateAsync(on ? RadioState.On : RadioState.Off);
            all &= result == RadioAccessStatus.Allowed;
        }
        return all;
    }

    private static async Task<IReadOnlyList<Radio>> RadiosAsync()
    {
        try
        {
            if (await Radio.RequestAccessAsync() != RadioAccessStatus.Allowed)
                return [];
            return await Radio.GetRadiosAsync();
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException or InvalidOperationException)
        {
            return [];
        }
    }

    // ---- Power mode ----
    // Windows 11's power mode (Settings > System > Power) is an overlay on the active power plan. powrprof exports
    // the overlay functions Settings itself uses; they are not in the SDK headers, so they are resolved at run time
    // and the Control Center hides the row when they are missing.

    private static readonly Guid EfficiencyOverlay = new("961cc777-2547-4f9d-8174-7d86181b8a7a");
    private static readonly Guid PerformanceOverlay = new("ded574b5-45a0-4f42-8737-46345c09c238");

    internal static unsafe PowerMode? ReadPowerMode()
    {
        if (!TryOverlay("PowerGetEffectiveOverlayScheme", out nint get))
            return null;
        Guid overlay;
        if (((delegate* unmanaged[Stdcall]<Guid*, uint>)get)(&overlay) != 0)
            return null;
        return overlay == EfficiencyOverlay ? PowerMode.Efficiency : overlay == PerformanceOverlay ? PowerMode.Performance : PowerMode.Balanced;
    }

    internal static unsafe bool SetPowerMode(PowerMode mode)
    {
        if (!TryOverlay("PowerSetActiveOverlayScheme", out nint set))
            return false;
        var overlay = mode switch
        {
            PowerMode.Efficiency => EfficiencyOverlay,
            PowerMode.Performance => PerformanceOverlay,
            _ => Guid.Empty,
        };
        return ((delegate* unmanaged[Stdcall]<Guid, uint>)set)(overlay) == 0;
    }

    private static nint _powrprof;

    private static bool TryOverlay(string name, out nint function)
    {
        function = 0;
        if (_powrprof == 0 && !NativeLibrary.TryLoad("powrprof.dll", typeof(SessionControls).Assembly, DllImportSearchPath.System32, out _powrprof))
            return false;
        return NativeLibrary.TryGetExport(_powrprof, name, out function);
    }

    // ---- Keep awake and lock ----

    private const uint EsContinuous = 0x80000000, EsSystemRequired = 0x1, EsDisplayRequired = 0x2;

    /// <summary>Keeps the PC and display awake while Helios runs. Call on the UI thread: the request belongs to it.</summary>
    internal static bool SetKeepAwake(bool awake) =>
        SetThreadExecutionState(awake ? EsContinuous | EsSystemRequired | EsDisplayRequired : EsContinuous) != 0;

    internal static bool Lock() => LockWorkStation();

    [LibraryImport("kernel32.dll")]
    private static partial uint SetThreadExecutionState(uint flags);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool LockWorkStation();
}
