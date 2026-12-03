using System.Diagnostics;
using System.Runtime.InteropServices;
using Helios.Library;
using Microsoft.Win32;
using Windows.ApplicationModel.AppExtensions;

namespace Helios_Launcher.Windows;

/// <summary>
/// Wraps the Windows Xbox mode (gaming full screen experience) API set and the per-user home app configuration.
/// Every call degrades to "unknown" on builds that do not implement api-ms-win-gaming-experience-l1-1-0.
/// </summary>
internal sealed partial class XboxMode : IDisposable
{
    private const string GamingApi = "api-ms-win-gaming-experience-l1-1-0.dll";
    private const string ConfigurationKey = @"Software\Microsoft\Windows\CurrentVersion\GamingConfiguration";

    private readonly ChangeRoutine _routine;
    private nint _registration;

    internal event Action? Changed;

    internal XboxMode()
    {
        _routine = _ =>
        {
            // Windows calls back on its own thread. Refresh the cached state before anyone hears about the change.
            Query();
            Changed?.Invoke();
        };
        try
        {
            if (RegisterGamingFullScreenExperienceChangeNotification(_routine, 0, out _registration) < 0)
                _registration = 0;
        }
        catch (Exception error) when (error is DllNotFoundException or EntryPointNotFoundException)
        {
            _registration = 0;
        }
        if (_registration != 0)
            Interlocked.Increment(ref _listeners);
    }

    // The shell asks "is Xbox mode on?" on every layout pass, key press and window change. While a change notification
    // is registered the answer is cached and refreshed by Windows' callback, so those checks cost a field read instead
    // of a call into the gaming API. Without a registration every check asks Windows, as before.
    private const int NotRead = -1, Unknown = 2;
    private static readonly object ActiveQueryLock = new();
    private static int _active = NotRead;
    private static int _listeners;
    private static readonly Lazy<bool?> Supported = new(() => Call(IsGamingFullScreenExperienceSupported));

    /// <summary>True when Windows reports Xbox mode changes, so callers can rely on <see cref="Changed"/>.</summary>
    internal static bool Notifies => Volatile.Read(ref _listeners) > 0;

    internal static bool? IsActive()
    {
        int cached = Volatile.Read(ref _active);
        if (cached == NotRead || !Notifies)
            return Query();
        return cached == Unknown ? null : cached == 1;
    }

    private static bool? Query()
    {
        lock (ActiveQueryLock)
        {
            bool? active = Call(IsGamingFullScreenExperienceActive);
            Volatile.Write(ref _active, active is { } on ? (on ? 1 : 0) : Unknown);
            return active;
        }
    }

    /// <summary>Whether this PC has Xbox mode at all. Fixed for the life of the Windows session, so read once.</summary>
    internal static bool? IsSupported() => Supported.Value;

    internal static bool CanSet() => Call(CanSetGamingFullScreenExperience) == true;

    internal enum SetResult { Done, AppliesAfterRestart, Declined }

    /// <summary>Enters or leaves Xbox mode.</summary>
    internal static SetResult Set(bool active)
    {
        try
        {
            int result = SetGamingFullScreenExperience(active);
            // Invalidate after any in-flight query has published. The next check asks Windows again.
            lock (ActiveQueryLock)
                Volatile.Write(ref _active, NotRead);
            // ERROR_FAIL_NOACTION_REBOOT: Windows accepted the change and applies it on restart. Handhelds that start
            // in Xbox mode offer a restart when re-entering, to bring back the background-process limits.
            return result == unchecked((int)0x8007015E) ? SetResult.AppliesAfterRestart
                : result >= 0 ? SetResult.Done : SetResult.Declined;
        }
        catch (Exception error) when (error is DllNotFoundException or EntryPointNotFoundException)
        {
            return SetResult.Declined;
        }
    }

    /// <summary>Enters or leaves Xbox mode. Returns false when Windows declined the request.</summary>
    internal static bool TrySet(bool active) => Set(active) != SetResult.Declined;

    /// <summary>The app user model ID Windows uses for this package, or null when running without package identity.</summary>
    internal static string? AppUserModelId
    {
        get
        {
            try
            {
                return global::Windows.ApplicationModel.Package.Current.Id.FamilyName + "!App";
            }
            catch (InvalidOperationException)
            {
                return null;
            }
        }
    }

    private const string ObservedHomeFile = "gaming-home.seen";
    private static bool _activatedAsHomeThisSession;

    /// <summary>True once Windows has activated Helios through Game Bar Home or Library (windows.gaming:///...).</summary>
    internal static bool ObservedAsHome { get; private set; }

    internal static void LoadObservedHome(string dataDirectory) =>
        ObservedAsHome = File.Exists(Path.Combine(dataDirectory, ObservedHomeFile));

    internal static void RecordObservedHome(string dataDirectory)
    {
        _activatedAsHomeThisSession = true;
        if (ObservedAsHome)
            return;
        ObservedAsHome = true;
        DiagnosticsLog.Append(Path.Combine(dataDirectory, ObservedHomeFile), DateTimeOffset.UtcNow.ToString("O"));
    }

    internal static bool IsManagedHome()
    {
        if (IsActive() != true)
            return false;
        var home = ReadHome();
        return home.IsHelios || (home.HomeApp is null && _activatedAsHomeThisSession);
    }

    internal static async Task<bool?> IsRegisteredAsync()
    {
        if (AppUserModelId is not { } appId)
            return null;
        try
        {
            var catalog = AppExtensionCatalog.Open("windows.gamingApp");
            var apps = await catalog.FindAllAsync();
            return apps.Any(app => string.Equals(app.AppInfo.AppUserModelId, appId, StringComparison.OrdinalIgnoreCase));
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException or InvalidOperationException)
        {
            return null;
        }
    }

    internal static GamingHomeState ReadHome()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(ConfigurationKey);
            return GamingHomeState.From(
                key?.GetValue("GamingHomeApp") as string,
                key?.GetValue("StartupToGamingHome") is int startup ? startup != 0 : null,
                AppUserModelId,
                ObservedAsHome);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Security.SecurityException)
        {
            return GamingHomeState.From(null, null, AppUserModelId, ObservedAsHome);
        }
    }

    /// <summary>
    /// Writes the per-user home configuration, as Windows Settings > Gaming > Xbox mode does. The package opts out of
    /// registry write virtualization (Package.appxmanifest), so these values reach the real HKCU hive Windows reads at
    /// sign-in instead of a private copy only Helios would see. Returns false when the write was refused.
    /// </summary>
    /// <param name="homeApp">GamingHomeApp to write, or null to leave it.</param>
    /// <param name="startupToHome">StartupToGamingHome to write, or null to leave it (or delete it with <paramref name="clearStartup"/>).</param>
    /// <param name="clearStartup">Delete StartupToGamingHome.</param>
    internal static bool WriteHome(string? homeApp, bool? startupToHome, bool clearStartup, bool clearHome = false)
    {
        if (homeApp is null && startupToHome is null && !clearStartup && !clearHome)
            return true;
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(ConfigurationKey, writable: true);
            if (homeApp is not null)
                key.SetValue("GamingHomeApp", homeApp, RegistryValueKind.String);
            else if (clearHome)
                key.DeleteValue("GamingHomeApp", throwOnMissingValue: false);
            if (startupToHome is { } startup)
                key.SetValue("StartupToGamingHome", startup ? 1 : 0, RegistryValueKind.DWord);
            else if (clearStartup)
                key.DeleteValue("StartupToGamingHome", throwOnMissingValue: false);
            return true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Security.SecurityException)
        {
            Debug.WriteLine($"GamingConfiguration write failed: {error.Message}");
            return false;
        }
    }

    internal static void WriteActivation(string dataDirectory, string activation, long? elapsedMilliseconds = null, bool? foreground = null)
    {
        string state = IsActive() is { } active ? (active ? "active" : "inactive") : "unknown";
        var home = ReadHome();
        string entry = $"{DateTimeOffset.UtcNow:O} activation={activation} xboxMode={state} "
            + $"home={(home.IsHelios ? "helios" : home.HomeApp ?? "unset")} startupToHome={home.StartupToHome?.ToString() ?? "unset"} "
            + $"lastObservedHome={home.ObservedAsHome}";
        if (elapsedMilliseconds is { } milliseconds)
            entry += $" windowMs={milliseconds}";
        if (foreground is { } focused)
            entry += $" foreground={focused}";
        if (!DiagnosticsLog.Append(Path.Combine(dataDirectory, "activation.log"), entry))
            Debug.WriteLine("activation.log could not be written");
    }

    public void Dispose()
    {
        if (_registration == 0)
            return;
        UnregisterGamingFullScreenExperienceChangeNotification(_registration);
        _registration = 0;
        Interlocked.Decrement(ref _listeners);
        GC.KeepAlive(_routine);
    }

    private static bool? Call(Func<bool> api)
    {
        try
        {
            return api();
        }
        catch (Exception error) when (error is DllNotFoundException or EntryPointNotFoundException)
        {
            return null;
        }
    }

    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    private delegate void ChangeRoutine(nint context);

    [DllImport(GamingApi)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsGamingFullScreenExperienceActive();

    [DllImport(GamingApi)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsGamingFullScreenExperienceSupported();

    [DllImport(GamingApi)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CanSetGamingFullScreenExperience();

    [DllImport(GamingApi)]
    private static extern int SetGamingFullScreenExperience([MarshalAs(UnmanagedType.Bool)] bool active);

    [DllImport(GamingApi)]
    private static extern int RegisterGamingFullScreenExperienceChangeNotification(ChangeRoutine routine, nint context, out nint registration);

    [DllImport(GamingApi)]
    private static extern void UnregisterGamingFullScreenExperienceChangeNotification(nint registration);
}
