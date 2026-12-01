using Helios.Library;

namespace Helios.Library.Tests;

public sealed class SessionEnvironmentTests
{
    private const string Helios = "KB01111.HeliosLauncher_abc!App";

    private static SessionEnvironment Environment(bool? active, bool? registered, string? home, bool? startup, bool restart = false) =>
        new(new SessionFacts(active, true, registered, GamingHomeState.From(home, startup, Helios), restart));

    [Fact]
    public void FullScreenIsNotXboxMode()
    {
        // Kind comes only from the Windows API, never from how Helios presents itself.
        Assert.Equal(SessionKind.DesktopWorkspace, Environment(false, true, Helios, true).Kind);
        Assert.Equal(SessionKind.DesktopWorkspace, Environment(null, true, Helios, true).Kind);
        Assert.Equal(SessionKind.XboxWorkspace, Environment(true, true, Helios, true).Kind);
    }

    [Fact]
    public void RegistrationAndSelectionAreSeparate()
    {
        var registeredNotSelected = Environment(true, true, GamingHomeState.XboxAppId, true);
        Assert.Equal(Fact.Yes, registeredNotSelected.Registered);
        Assert.Equal(Fact.No, registeredNotSelected.Selected);
        Assert.Equal(OptimizationStatus.NotConfigured, registeredNotSelected.Optimization);

        var unknown = Environment(true, null, null, null);
        Assert.Equal(Fact.Unknown, unknown.Registered);
        Assert.Equal(Fact.Unknown, unknown.Selected);
    }

    [Fact]
    public void OptimizationIsNeverReportedAsVerified()
    {
        var configured = Environment(true, true, Helios, true);
        Assert.Equal(OptimizationStatus.ConfiguredUnverified, configured.Optimization);
        var line = configured.Describe().Single(row => row.Label == "Startup optimizations");
        Assert.Contains("cannot verify", line.Value);
        Assert.Equal(Fact.Unknown, line.State);

        Assert.Equal(OptimizationStatus.NotConfigured, Environment(true, true, Helios, false).Optimization);
    }

    [Fact]
    public void RestartRequiredWins()
    {
        var pending = Environment(true, true, Helios, true, restart: true);
        Assert.Equal(OptimizationStatus.RestartRequired, pending.Optimization);
        Assert.Equal("Yes", pending.Describe().Single(row => row.Label == "Restart required").Value);
    }
}

public sealed class SessionLifecycleTests
{
    [Fact]
    public void StartsInStartupAndMovesToForeground()
    {
        var lifecycle = new SessionLifecycleManager();
        Assert.Equal(SessionState.Startup, lifecycle.State);
        Assert.False(lifecycle.Policy.AllowPlugins, "plugins wait until startup completes");
        lifecycle.StartupComplete();
        Assert.Equal(SessionState.Foreground, lifecycle.State);
        Assert.True(lifecycle.Policy.AnimateAmbient);
    }

    [Fact]
    public void GamesAreAggressiveAndAppsAreLight()
    {
        var lifecycle = new SessionLifecycleManager();
        lifecycle.StartupComplete();
        var changes = new List<(SessionState, SessionState)>();
        lifecycle.Changed += (from, to) => changes.Add((from, to));

        lifecycle.SetForeground(ForegroundKind.Game);
        var game = lifecycle.Policy;
        Assert.Equal(SessionState.Game, lifecycle.State);
        Assert.False(game.AnimateAmbient);
        Assert.False(game.KeepGpuSurfaces);
        Assert.False(game.AllowPlugins);
        Assert.False(game.AllowDiscovery);
        Assert.False(game.AllowBackgroundNetwork);
        Assert.Null(game.ClockInterval);
        Assert.True(game.EcoQoS);

        lifecycle.SetForeground(ForegroundKind.App);
        Assert.Equal(SessionState.Productivity, lifecycle.State);
        Assert.True(lifecycle.Policy.AllowPlugins, "widgets for work apps stay available");
        Assert.False(lifecycle.Policy.AnimateAmbient);

        lifecycle.SetForeground(ForegroundKind.Helios);
        Assert.Equal(
            [(SessionState.Foreground, SessionState.Game), (SessionState.Game, SessionState.Productivity), (SessionState.Productivity, SessionState.Foreground)],
            changes);
    }

    [Fact]
    public void OverlayAndSuspendTakePriority()
    {
        var lifecycle = new SessionLifecycleManager();
        lifecycle.StartupComplete();
        lifecycle.SetForeground(ForegroundKind.Game);
        lifecycle.SetOverlay(true);
        Assert.Equal(SessionState.Overlay, lifecycle.State);
        lifecycle.SetSystemSuspended(true);
        Assert.Equal(SessionState.Suspended, lifecycle.State);
        lifecycle.SetSystemSuspended(false);
        lifecycle.SetOverlay(false);
        Assert.Equal(SessionState.Game, lifecycle.State);
    }

    [Fact]
    public void OverlayOverHeliosIsJustForeground()
    {
        var lifecycle = new SessionLifecycleManager();
        lifecycle.StartupComplete();
        lifecycle.SetOverlay(true);
        Assert.Equal(SessionState.Foreground, lifecycle.State);
    }

    [Fact]
    public void RecoveryNeverAllowsPlugins()
    {
        var lifecycle = new SessionLifecycleManager(recovery: true);
        lifecycle.StartupComplete();
        Assert.Equal(SessionState.Recovery, lifecycle.State);
        lifecycle.SetForeground(ForegroundKind.App);
        Assert.False(lifecycle.Policy.AllowPlugins);
        lifecycle.LeaveRecovery();
        Assert.True(lifecycle.Policy.AllowPlugins);
    }

    [Fact]
    public void IdleSlowsTheClock()
    {
        var lifecycle = new SessionLifecycleManager();
        lifecycle.StartupComplete();
        lifecycle.SetIdle(true);
        Assert.Equal(SessionState.Idle, lifecycle.State);
        Assert.Equal(TimeSpan.FromSeconds(60), lifecycle.Policy.ClockInterval);
    }

    [Fact]
    public void NoEventWithoutAChange()
    {
        var lifecycle = new SessionLifecycleManager();
        int events = 0;
        lifecycle.Changed += (_, _) => events++;
        lifecycle.SetForeground(ForegroundKind.Helios);
        lifecycle.SetOverlay(true); // Over Helios: still Startup.
        Assert.Equal(0, events);
    }

    [Fact]
    public void EveryStateHasAPolicy()
    {
        foreach (var state in Enum.GetValues<SessionState>())
            Assert.NotNull(ResourcePolicy.For(state));
    }
}
