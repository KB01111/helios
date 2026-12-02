using Helios.Library;
using Helios.Plugin.Client;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;

namespace Helios_Launcher;

/// <summary>
/// Session lifecycle: one <see cref="SessionLifecycleManager"/> decides the operating state from what is in front,
/// the overlay, sleep and recovery; this file applies its resource policy to the process, Helios Core and plugins.
/// </summary>
public sealed partial class Dashboard
{
    /// <summary>Written by App when it logs a crash; the next start runs in recovery (safe) mode once.</summary>
    internal const string RecoveryMarker = "recovery.pending";

    private SessionLifecycleManager _lifecycle = null!;
    private CoreSupervisor? _core;
    private bool _restartRequired;
    private bool? _registered;
    private bool _processModeWarned;

    private void InitializeLifecycle()
    {
        string marker = Path.Combine(_window.DataDirectory, RecoveryMarker);
        bool recovery = false;
        try
        {
            if (File.Exists(marker))
            {
                recovery = true;
                File.Delete(marker); // One recovery session per crash, never a permanent safe mode.
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            System.Diagnostics.Debug.WriteLine(error.Message);
        }
        _lifecycle = new SessionLifecycleManager(recovery);
        _lifecycle.Changed += SessionStateChanged;
        _core = CreateCore(recovery);
        _window.Closed += (_, _) =>
        {
            if (_core is { } core)
                _ = core.DisposeAsync().AsTask();
        };
    }

    private CoreSupervisor CreateCore(bool safeMode)
    {
        var core = new CoreSupervisor(new CoreOptions(
            Path.Combine(AppContext.BaseDirectory, "HeliosCore", "helios-core.exe"),
            Path.Combine(_window.DataDirectory, "core"),
            Path.Combine(AppContext.BaseDirectory, "Plugins"),
            Path.Combine(_window.DataDirectory, "plugins"),
            SafeMode: safeMode));
        core.StatusChanged += _ => DispatcherQueue.TryEnqueue(() =>
        {
            if (_screen == Screen.Settings && _settingsPage == SettingsPage.Plugins)
                RenderCoreState();
        });
        core.EventReceived += (topic, payload) =>
        {
            if (topic.StartsWith("plugin.", StringComparison.Ordinal))
                DispatcherQueue.TryEnqueue(() => _ = RefreshPluginWidgetsAsync());
        };
        return core;
    }

    /// <summary>True once Helios Core has been started by something the user did; startup never starts it.</summary>
    private bool CoreRunning => _core?.Status == CoreStatus.Running;

    private void SessionStateChanged(SessionState previous, SessionState next)
    {
        var policy = _lifecycle.Policy;
        if (_xboxHomeActive && next == SessionState.Game)
        {
            CancelWallpaperAccentLoad();
            _graphics.SetSuspended(true);
            _clock.Stop();
        }
        if (!policy.AllowPlugins)
            StopPluginRefresh();
        else if (next == SessionState.Foreground && previous != SessionState.Startup)
            _ = RefreshPluginWidgetsAsync();
        if (CoreRunning && _core is { } core)
        {
            core.ApplyPriority(policy.Priority == ProcessPriority.BelowNormal);
            _ = PushPolicyAsync(core, next);
        }
    }

    private static async Task PushPolicyAsync(CoreSupervisor core, SessionState state)
    {
        try
        {
            await core.SetPolicyAsync(state switch
            {
                SessionState.Startup => CoreResourceState.Startup,
                SessionState.Productivity => CoreResourceState.Productivity,
                SessionState.Game => CoreResourceState.Game,
                SessionState.Overlay => CoreResourceState.Overlay,
                SessionState.Idle => CoreResourceState.Idle,
                SessionState.Suspended => CoreResourceState.Suspended,
                SessionState.Recovery => CoreResourceState.Recovery,
                _ => CoreResourceState.Foreground,
            });
        }
        catch (Exception error) when (error is CoreException or CoreUnavailableException or OperationCanceledException)
        {
            // The backend restarts on demand and picks up the policy then.
            System.Diagnostics.Debug.WriteLine(error.Message);
        }
    }

    /// <summary>Classifies what took the foreground for the lifecycle: a game, or any other app.</summary>
    private void ClassifyForeground(OverlayRoute route)
    {
        if (_windowActive)
            return;
        _lifecycle.SetOverlay(_overlay?.IsOpen == true || _switcher?.IsOpen == true);
        _lifecycle.SetForeground(route is OverlayRoute.Game or OverlayRoute.Steam ? ForegroundKind.Game : ForegroundKind.App);
    }

    /// <summary>Applies EcoQoS and priority and records it when Windows refuses either one.</summary>
    private void ApplyProcessMode(bool background)
    {
        var result = ProcessMode.SetBackground(background);
        if (result.Verified || _processModeWarned)
            return;
        _processModeWarned = true;
        DiagnosticsLog.Append(Path.Combine(_window.DataDirectory, "activation.log"),
            $"{DateTimeOffset.UtcNow:O} processMode background={background} ecoQoS={result.EcoQoS} priority={result.Priority} error={result.Error}");
    }

    // ---- Xbox mode facts ----

    private SessionEnvironment ReadEnvironment() => new(new SessionFacts(
        XboxMode.IsActive(), XboxMode.IsSupported(), _registered, XboxMode.ReadHome(), _restartRequired));

    private void RenderEnvironment()
    {
        var environment = ReadEnvironment();
        var lines = environment.Describe();
        OptimizationState.Text = lines.Single(line => line.Label == "Startup optimizations").Value;
        EnvironmentState.Text = environment.Kind == SessionKind.XboxWorkspace ? "Xbox Workspace" : "Desktop Workspace";
        RestartForModeButton.Visibility = Visible(_restartRequired);
    }

    private void RestartForModeClicked(object sender, RoutedEventArgs args)
    {
        // Always confirmed: a restart closes every app.
        OpenPowerMenu(fromClose: false);
        Confirm("Restart now?", PowerAction.Restart, "Restart", "Restarting…");
    }
}
