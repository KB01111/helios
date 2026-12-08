using System.Text.Json;

namespace Helios.Library;

/// <summary>
/// What Helios Desktop's tiler is doing, from the shell's <c>tiling</c> message (<c>ShellMessage::Tiling</c> in
/// <c>native/crates/helios-ipc/src/shell.rs</c>). The hub shows it in Settings; its own tiler stays off while Desktop's
/// runs (they share <see cref="TilingPolicy.SessionMutexName"/>).
/// </summary>
public sealed record ShellTilingState(ulong Revision, bool Active, bool Paused, int Windows, string? Workspace)
{
    /// <summary>Reads a <c>tiling</c> message body, or null when it is malformed (a newer or broken shell).</summary>
    public static ShellTilingState? Read(JsonElement body)
    {
        if (body.ValueKind != JsonValueKind.Object
            || !body.TryGetProperty("revision", out var revision) || revision.ValueKind != JsonValueKind.Number
            || !revision.TryGetUInt64(out ulong number)
            || !body.TryGetProperty("active", out var active) || active.ValueKind is not (JsonValueKind.True or JsonValueKind.False))
            return null;
        bool paused = body.TryGetProperty("paused", out var p) && p.ValueKind == JsonValueKind.True;
        int windows = body.TryGetProperty("windows", out var w) && w.ValueKind == JsonValueKind.Number
            && w.TryGetInt32(out int count) && count >= 0 ? count : 0;
        string? workspace = body.TryGetProperty("workspace", out var s) && s.ValueKind == JsonValueKind.String
            ? s.GetString() : null;
        return new ShellTilingState(number, active.GetBoolean(), paused, windows, workspace);
    }

    /// <summary>
    /// Whether <paramref name="next"/> replaces <paramref name="current"/>: always for a new connection (a restarted
    /// shell counts from 1 again), otherwise only when it is newer.
    /// </summary>
    public static bool Replaces(ShellTilingState? current, bool sameConnection, ShellTilingState next) =>
        current is null || !sameConnection || next.Revision > current.Revision;

    /// <summary>One line for Settings.</summary>
    public string Describe() =>
        !Active ? "Helios Desktop is not tiling windows."
        : Paused ? "Helios Desktop's tiling is paused while a full-screen app is in front."
        : (Workspace is { Length: > 0 } name ? $"Helios Desktop is tiling the {char.ToUpperInvariant(name[0])}{name[1..]} workspace" : "Helios Desktop is tiling")
          + (Windows == 1 ? " (1 window)." : $" ({Windows} windows).");
}
