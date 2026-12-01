namespace Helios.Library;

/// <summary>The shell's operating state. Mirrors <c>ResourceState</c> in the Helios Core protocol.</summary>
public enum SessionState
{
    /// <summary>Loading: only essential services and cached workspace data.</summary>
    Startup,
    /// <summary>Helios is in front: normal rendering and interaction.</summary>
    Foreground,
    /// <summary>Another app (an editor, a browser) is in front: invisible graphics and optional providers stop.</summary>
    Productivity,
    /// <summary>A game is in front: Helios keeps only what the player explicitly enabled.</summary>
    Game,
    /// <summary>The Helios overlay or app switcher is open over another app.</summary>
    Overlay,
    /// <summary>Helios is in front but nobody has touched it for a while.</summary>
    Idle,
    /// <summary>The PC is going to sleep: no polling, no timers.</summary>
    Suspended,
    /// <summary>Helios restarted after a crash or was started in safe mode: no optional plugins.</summary>
    Recovery,
}

/// <summary>What is in front, as the shell classifies it.</summary>
public enum ForegroundKind { Helios, App, Game }

/// <summary>Which process priority Helios asks Windows for.</summary>
public enum ProcessPriority { Normal, BelowNormal }

/// <summary>What Helios may do in a state. Each switch maps to one concrete subsystem.</summary>
/// <param name="AnimateAmbient">Aurora, light rays, living background and particles.</param>
/// <param name="KeepGpuSurfaces">Keep backdrop textures and the artwork cache in memory.</param>
/// <param name="ClockInterval">How often the clock refreshes, or null when it is stopped.</param>
/// <param name="AllowDiscovery">Library scans and app discovery may run.</param>
/// <param name="AllowPlugins">Optional plugins may be called (renders and commands).</param>
/// <param name="AllowBackgroundNetwork">Non-essential network requests may run.</param>
/// <param name="EcoQoS">Ask Windows to run Helios in efficiency mode.</param>
public sealed record ResourcePolicy(
    bool AnimateAmbient,
    bool KeepGpuSurfaces,
    TimeSpan? ClockInterval,
    bool AllowDiscovery,
    bool AllowPlugins,
    bool AllowBackgroundNetwork,
    bool EcoQoS,
    ProcessPriority Priority)
{
    public static ResourcePolicy For(SessionState state) => state switch
    {
        SessionState.Startup => new(false, true, TimeSpan.FromSeconds(15), true, false, false, false, ProcessPriority.Normal),
        SessionState.Foreground => new(true, true, TimeSpan.FromSeconds(15), true, true, true, false, ProcessPriority.Normal),
        SessionState.Idle => new(false, true, TimeSpan.FromSeconds(60), false, true, false, false, ProcessPriority.Normal),
        SessionState.Overlay => new(false, false, TimeSpan.FromSeconds(15), false, true, false, false, ProcessPriority.Normal),
        SessionState.Productivity => new(false, false, null, false, true, false, true, ProcessPriority.BelowNormal),
        SessionState.Game => new(false, false, null, false, false, false, true, ProcessPriority.BelowNormal),
        SessionState.Suspended => new(false, false, null, false, false, false, true, ProcessPriority.BelowNormal),
        SessionState.Recovery => new(true, true, TimeSpan.FromSeconds(15), true, false, false, false, ProcessPriority.Normal),
        _ => throw new ArgumentOutOfRangeException(nameof(state)),
    };
}

/// <summary>
/// The single place that decides the shell's operating state from its inputs. Subsystems never infer the state
/// themselves; they react to <see cref="Changed"/>. Pure and deterministic, so every transition is unit-tested.
/// </summary>
public sealed class SessionLifecycleManager
{
    private ForegroundKind _foreground = ForegroundKind.Helios;
    private bool _starting = true;
    private bool _overlay;
    private bool _idle;
    private bool _systemSuspended;

    public SessionLifecycleManager(bool recovery = false)
    {
        Recovery = recovery;
        State = Compute();
    }

    /// <summary>Safe mode: optional plugins stay off whatever the state.</summary>
    public bool Recovery { get; private set; }

    public SessionState State { get; private set; }

    public ResourcePolicy Policy => Recovery ? ResourcePolicy.For(State) with { AllowPlugins = false } : ResourcePolicy.For(State);

    /// <summary>Raised after every state change with the previous and the new state.</summary>
    public event Action<SessionState, SessionState>? Changed;

    public void StartupComplete() => Update(() => _starting = false);

    public void SetForeground(ForegroundKind kind) => Update(() => _foreground = kind);

    public void SetOverlay(bool open) => Update(() => _overlay = open);

    public void SetIdle(bool idle) => Update(() => _idle = idle);

    public void SetSystemSuspended(bool suspended) => Update(() => _systemSuspended = suspended);

    public void LeaveRecovery() => Update(() => Recovery = false);

    private void Update(Action change)
    {
        change();
        var next = Compute();
        if (next == State)
            return;
        var previous = State;
        State = next;
        Changed?.Invoke(previous, next);
    }

    private SessionState Compute()
    {
        if (_systemSuspended)
            return SessionState.Suspended;
        if (_overlay && _foreground != ForegroundKind.Helios)
            return SessionState.Overlay;
        return _foreground switch
        {
            ForegroundKind.Game => SessionState.Game,
            ForegroundKind.App => SessionState.Productivity,
            _ when _starting => SessionState.Startup,
            _ when Recovery => SessionState.Recovery,
            _ when _idle => SessionState.Idle,
            _ => SessionState.Foreground,
        };
    }
}
