using System.Text.Json;

namespace Helios.Library;

/// <summary>The taskbar guard's exit codes (native/shell/helios-guard/src/plan.rs, <c>Exit</c>).</summary>
public enum GuardExit
{
    /// <summary>Restored and verified (released, the owner ended, the session is ending).</summary>
    Restored = 0,
    BadArguments = 2,
    /// <summary>Another guard of the same owner kind held the session for the whole wait.</summary>
    Busy = 3,
    OwnerGone = 4,
    SetupFailed = 5,
    /// <summary>Helios Desktop's takeover is live: Desktop and Helios mode never share the taskbar.</summary>
    OtherOwner = 6,
    /// <summary>No Explorer taskbar to replace; nothing was changed.</summary>
    NoExplorer = 7,
    /// <summary>The takeover could not be verified in time; Windows was put back.</summary>
    NotVerified = 8,
    /// <summary>The user changed the taskbar setting in Windows; released, keeping their choice.</summary>
    UserChanged = 9,
    /// <summary>Explorer did not come back; the record is kept for the next start or Helios Recovery.</summary>
    RestoreIncomplete = 10,
    /// <summary>Helios Recovery asked for Windows back.</summary>
    Recovered = 12,
}

/// <summary>What the hub does after its taskbar guard ended.</summary>
public enum GuardStopReaction
{
    /// <summary>Expected, or nothing more to do.</summary>
    None,
    /// <summary>Start another guard (an earlier one was still finishing).</summary>
    RetryGuard,
    /// <summary>
    /// The guard died or failed: put back whatever its record holds (<c>helios-guard --recover --no-marker</c>) and
    /// leave Explorer's taskbar showing. A failed handoff returns to Windows; the hub never hides it in-process then.
    /// </summary>
    ReturnToWindows,
    /// <summary>Helios Recovery ran: leave Helios mode.</summary>
    LeaveHeliosMode,
}

/// <summary>
/// The hub's half of the taskbar takeover, free of Win32 so it can be tested. The guard owns the journal and every
/// change to Explorer; these rules decide what the hub does with its answers, and how the development path without
/// the guard restores a record it finds.
/// </summary>
public static class TaskbarTakeover
{
    /// <summary><c>ABS_AUTOHIDE</c>.</summary>
    public const uint AutoHide = 0x1;

    /// <summary><c>ABS_AUTOHIDE | ABS_ALWAYSONTOP</c>: anything else in a record is damage.</summary>
    public const uint StateMask = 0x3;

    public const int GuardRetries = 3;

    /// <summary>The state to set while Helios replaces the taskbar, or null when auto-hide is already on.</summary>
    public static uint? TakeoverState(uint original) => (original & AutoHide) == 0 ? original | AutoHide : null;

    /// <summary>
    /// What a restore writes: the original, but only while the taskbar still has the state Helios set. A newer choice
    /// the user made in Windows Settings meanwhile is kept. Mirrors <c>plan::restore_state</c>.
    /// </summary>
    public static uint? RestoreState(uint? original, uint? applied, uint current)
    {
        if (original is not { } before)
            return null;
        if ((applied ?? TakeoverState(before)) is not { } ours)
            return null;
        return current == ours && current != before ? before : null;
    }

    /// <summary>What the hub does when its guard ended. <paramref name="asked"/>: the hub released it.</summary>
    public static GuardStopReaction OnGuardExit(int code, bool asked, int retries)
    {
        if (code == (int)GuardExit.Recovered)
            return GuardStopReaction.LeaveHeliosMode;
        if (asked)
            return GuardStopReaction.None;
        return (GuardExit)code switch
        {
            GuardExit.Restored => GuardStopReaction.None,
            GuardExit.Busy => retries < GuardRetries ? GuardStopReaction.RetryGuard : GuardStopReaction.ReturnToWindows,
            // Helios Desktop has the taskbar: it is already replaced, and the hub must not touch it.
            GuardExit.OtherOwner => GuardStopReaction.None,
            GuardExit.NoExplorer => GuardStopReaction.None,
            // The user chose a taskbar setting in Windows: never fight it.
            GuardExit.UserChanged => GuardStopReaction.None,
            // The record is kept; the next start or Helios Recovery finishes the restore.
            GuardExit.RestoreIncomplete => GuardStopReaction.None,
            _ => GuardStopReaction.ReturnToWindows,
        };
    }

    /// <summary>A guard record as the development path reads it.</summary>
    public readonly record struct Record(uint? TaskbarState, uint? AppliedState, string? OwnerKind, string Phase);

    /// <summary>
    /// Reads a guard record (version 1 or 2). Null when the text is not a record. States Windows never reports are
    /// dropped rather than written back.
    /// </summary>
    public static Record? ReadRecord(string json)
    {
        try
        {
            using var document = JsonDocument.Parse(json);
            var root = document.RootElement;
            if (root.ValueKind != JsonValueKind.Object || !root.TryGetProperty("ownerPid", out var owner)
                || owner.ValueKind != JsonValueKind.Number)
                return null;
            string phase = root.TryGetProperty("phase", out var p) && p.ValueKind == JsonValueKind.String
                ? p.GetString()! : "active";
            if (phase is not ("inactive" or "preparing" or "active" or "restoring"))
                return null;
            string? kind = root.TryGetProperty("ownerKind", out var k) && k.ValueKind == JsonValueKind.String ? k.GetString() : null;
            return new Record(State(root, "taskbarState"), State(root, "appliedState"), kind, phase);
        }
        catch (JsonException)
        {
            return null;
        }
    }

    private static uint? State(JsonElement root, string name) =>
        root.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.Number
            && value.TryGetUInt32(out uint state) && (state & ~StateMask) == 0 ? state : null;
}
