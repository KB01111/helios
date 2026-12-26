namespace Helios.Library;

/// <summary>
/// Best-effort identity for a native window. Capture on the keyboard thread and
/// compare on dispatch to avoid acting on a different foreground owner. Windows
/// can still reuse a handle on the same thread, and the check and Win32 action
/// are not atomic.
/// </summary>
public readonly record struct TilingWindowIdentity(nint Window, uint Process, uint Thread)
{
    public bool IsValid => Window != 0 && Process != 0 && Thread != 0;
    public bool Matches(TilingWindowIdentity current) => IsValid && this == current;
}

/// <summary>
/// Original placements for windows moved by the tiler. A handle alone is not a
/// window identity: a closed window's handle may be reused by another owner.
/// The original is retained across minimize, hide and retile for the same owner.
/// </summary>
public sealed class TilingRestorationJournal<TPlacement> where TPlacement : struct
{
    private readonly Dictionary<nint, (uint Process, uint Thread, TPlacement Placement)> _originals = [];

    public IEnumerable<nint> Windows => _originals.Keys;

    /// <summary>A window must have a recoverable original placement before it can be tiled.</summary>
    public bool TryRemember(nint window, uint process, uint thread, Func<TPlacement?> capture)
    {
        if (window == 0 || process == 0 || thread == 0)
            return false;
        if (_originals.TryGetValue(window, out var saved))
        {
            if (saved.Process == process && saved.Thread == thread)
                return true;
            _originals.Remove(window);
        }
        if (capture() is not { } placement)
            return false;
        _originals.Add(window, (process, thread, placement));
        return true;
    }

    /// <summary>
    /// Capture then revalidate an admission before the caller moves or manages the window.
    /// On failure, roll back a new capture or a definitively stale owner, but keep a previously
    /// valid restore point if the same live handle's owner is temporarily unreadable.
    /// The observer returns an empty identity for a destroyed window.
    /// </summary>
    public bool TryRememberForAdmission(nint window, uint process, uint thread, Func<TPlacement?> capture,
        Func<TilingWindowIdentity> observeOwner)
    {
        bool retained = MatchesOwner(window, process, thread);
        if (!TryRemember(window, process, thread, capture))
            return false;
        var expected = new TilingWindowIdentity(window, process, thread);
        var observed = observeOwner();
        if (expected.Matches(observed))
            return true;
        if (!retained || observed.Window != window || observed.IsValid)
            Remove(window);
        return false;
    }

    /// <summary>Used before moving a window or resetting its attributes.</summary>
    public bool MatchesOwner(nint window, uint process, uint thread) =>
        process != 0 && thread != 0 && _originals.TryGetValue(window, out var saved)
        && saved.Process == process && saved.Thread == thread;

    /// <summary>Take an original only if the current owner is the one that was recorded.</summary>
    public bool TryTake(nint window, uint process, uint thread, out TPlacement placement)
    {
        if (_originals.Remove(window, out var saved) && process != 0 && thread != 0
            && saved.Process == process && saved.Thread == thread)
        {
            placement = saved.Placement;
            return true;
        }
        placement = default;
        return false;
    }

    public void Remove(nint window) => _originals.Remove(window);
    public void Clear() => _originals.Clear();
}
