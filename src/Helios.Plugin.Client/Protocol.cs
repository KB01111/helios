using System.Buffers.Binary;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Helios.Plugin.Client;

/// <summary>
/// The Helios Core wire protocol, version 1. Mirrors <c>native/crates/helios-ipc</c>: each frame is a little-endian
/// u32 length and one JSON object, at most <see cref="MaxFrameBytes"/>. Requests are written by hand with
/// <see cref="Utf8JsonWriter"/>; results are read with source-generated metadata, so nothing needs reflection.
/// </summary>
public static class Protocol
{
    public const int Version = 1;
    public const int MaxFrameBytes = 256 * 1024;
    public const int MaxTimeoutMs = 30_000;

    /// <summary>Builds a request frame body: <c>{"kind":"request","id":…,"timeout_ms":…,"call":{"method":…,"params":…}}</c>.</summary>
    public static byte[] Request(ulong id, string method, int? timeoutMs, Action<Utf8JsonWriter>? writeParams)
    {
        using var buffer = new MemoryStream();
        using (var writer = new Utf8JsonWriter(buffer))
        {
            writer.WriteStartObject();
            writer.WriteString("kind", "request");
            writer.WriteNumber("id", id);
            if (timeoutMs is { } timeout)
                writer.WriteNumber("timeout_ms", Math.Clamp(timeout, 1, MaxTimeoutMs));
            writer.WriteStartObject("call");
            writer.WriteString("method", method);
            if (writeParams is not null)
            {
                writer.WritePropertyName("params");
                writeParams(writer);
            }
            writer.WriteEndObject();
            writer.WriteEndObject();
        }
        return buffer.ToArray();
    }

    public static byte[] Cancel(ulong id) =>
        JsonSerializer.SerializeToUtf8Bytes(new CancelFrame("cancel", id), CoreJson.Default.CancelFrame);

    public static byte[] Frame(byte[] body)
    {
        if (body.Length is 0 or > MaxFrameBytes)
            throw new ArgumentException($"Frames must be 1 to {MaxFrameBytes} bytes.", nameof(body));
        var frame = new byte[4 + body.Length];
        BinaryPrimitives.WriteUInt32LittleEndian(frame, (uint)body.Length);
        body.CopyTo(frame, 4);
        return frame;
    }

    /// <summary>Reads one frame body, or null at a clean end of stream. Oversized frames throw before allocating.</summary>
    public static async Task<byte[]?> ReadFrameAsync(Stream stream, CancellationToken cancellation)
    {
        var header = new byte[4];
        int read = 0;
        while (read < 4)
        {
            int n = await stream.ReadAsync(header.AsMemory(read), cancellation).ConfigureAwait(false);
            if (n == 0)
                return read == 0 ? null : throw new EndOfStreamException("The frame header was cut off.");
            read += n;
        }
        uint length = BinaryPrimitives.ReadUInt32LittleEndian(header);
        if (length is 0 or > MaxFrameBytes)
            throw new InvalidDataException($"Frame of {length} bytes is outside the 1 to {MaxFrameBytes} byte limit.");
        var body = new byte[length];
        await stream.ReadExactlyAsync(body, cancellation).ConfigureAwait(false);
        return body;
    }

    /// <summary>Classifies an incoming frame.</summary>
    public static Incoming Parse(byte[] body)
    {
        using var document = JsonDocument.Parse(body);
        var root = document.RootElement;
        string kind = root.GetProperty("kind").GetString() ?? string.Empty;
        switch (kind)
        {
            case "response":
                ulong id = root.GetProperty("id").GetUInt64();
                if (root.TryGetProperty("ok", out var ok))
                    return new Incoming.Response(id, ok.Clone(), null);
                var error = root.GetProperty("error");
                return new Incoming.Response(id, null, new CoreError(
                    ParseCode(error.GetProperty("code").GetString()), error.GetProperty("message").GetString() ?? string.Empty));
            case "event":
                return new Incoming.Event(root.GetProperty("topic").GetString() ?? string.Empty, root.GetProperty("payload").Clone());
            default:
                throw new InvalidDataException($"Unexpected frame kind '{kind}'.");
        }
    }

    private static CoreErrorCode ParseCode(string? code) => code switch
    {
        "invalid_request" => CoreErrorCode.InvalidRequest,
        "unsupported_version" => CoreErrorCode.UnsupportedVersion,
        "handshake_required" => CoreErrorCode.HandshakeRequired,
        "not_found" => CoreErrorCode.NotFound,
        "permission_denied" => CoreErrorCode.PermissionDenied,
        "disabled" => CoreErrorCode.Disabled,
        "suspended" => CoreErrorCode.Suspended,
        "plugin_failed" => CoreErrorCode.PluginFailed,
        "budget_exceeded" => CoreErrorCode.BudgetExceeded,
        "timeout" => CoreErrorCode.Timeout,
        "cancelled" => CoreErrorCode.Cancelled,
        "busy" => CoreErrorCode.Busy,
        "shutting_down" => CoreErrorCode.ShuttingDown,
        _ => CoreErrorCode.Internal,
    };
}

public abstract record Incoming
{
    public sealed record Response(ulong Id, JsonElement? Ok, CoreError? Error) : Incoming;

    public sealed record Event(string Topic, JsonElement Payload) : Incoming;
}

public enum CoreErrorCode
{
    InvalidRequest, UnsupportedVersion, HandshakeRequired, NotFound, PermissionDenied, Disabled, Suspended,
    PluginFailed, BudgetExceeded, Timeout, Cancelled, Busy, ShuttingDown, Internal,
}

public sealed record CoreError(CoreErrorCode Code, string Message);

/// <summary>Helios Core answered a request with an error.</summary>
public sealed class CoreException(CoreError error) : Exception(error.Message)
{
    public CoreError Error { get; } = error;
}

/// <summary>Helios Core is not running, could not be started, or the connection dropped.</summary>
public sealed class CoreUnavailableException(string message, Exception? inner = null) : Exception(message, inner);

// ---- Results ----

/// <summary>Mirrors <c>ResourceState</c>; the same names as <c>Helios.Library.SessionState</c>.</summary>
public enum CoreResourceState { Startup, Foreground, Productivity, Game, Overlay, Idle, Suspended, Recovery }

public enum PluginState { Ready, Running, Suspended, Disabled, NeedsConsent, Faulted, Invalid }

public sealed record HelloResult(int Protocol, string Server, bool SafeMode);

public sealed record HealthResult(ulong UptimeMs, uint PluginsRunning, CoreResourceState Policy, bool SafeMode);

public sealed record PluginStats(ulong Calls, ulong Failures, ulong FuelConsumed, ulong PeakMemoryBytes, ulong TotalCallMicros, uint Instantiations);

public sealed record PluginInfo(
    string Id,
    string Name,
    string Version,
    string Description,
    string Runtime,
    bool Bundled,
    PluginState State,
    IReadOnlyList<string> Requested,
    IReadOnlyList<string> Granted,
    IReadOnlyList<string> Surfaces,
    string? Error,
    PluginStats? Stats);

public sealed record CommandInfo(string Plugin, string Id, string Title, IReadOnlyList<string> Keywords);

public sealed record InvokeResult(string Message);

public enum NodeKind { Column, Row, Text, Icon, Button, Slider, Progress, List, Card, Expander, Notification }

public enum Emphasis { Normal, Muted, Strong, Accent }

/// <summary>A node of a plugin widget. The shell renders it with its own components.</summary>
public sealed record WidgetNode(
    NodeKind Kind,
    uint? Parent,
    string Key,
    string? Text = null,
    string? Icon = null,
    double? Value = null,
    string? Action = null,
    Emphasis Emphasis = Emphasis.Normal);

public sealed record Widget(string Title, IReadOnlyList<WidgetNode> Nodes, uint? RefreshAfterMs);

/// <summary>The cancel frame. Public only because the generated JSON context is.</summary>
public sealed record CancelFrame(string Kind, ulong Id);

internal sealed class SnakeEnum<T>() : JsonStringEnumConverter<T>(JsonNamingPolicy.SnakeCaseLower, allowIntegerValues: false)
    where T : struct, Enum;

[JsonSourceGenerationOptions(
    PropertyNamingPolicy = JsonKnownNamingPolicy.SnakeCaseLower,
    Converters = [typeof(SnakeEnum<CoreResourceState>), typeof(SnakeEnum<PluginState>), typeof(SnakeEnum<NodeKind>), typeof(SnakeEnum<Emphasis>)])]
[JsonSerializable(typeof(HelloResult))]
[JsonSerializable(typeof(HealthResult))]
[JsonSerializable(typeof(PluginInfo[]))]
[JsonSerializable(typeof(PluginInfo))]
[JsonSerializable(typeof(CommandInfo[]))]
[JsonSerializable(typeof(InvokeResult))]
[JsonSerializable(typeof(Widget))]
[JsonSerializable(typeof(CancelFrame))]
[JsonSerializable(typeof(CoreResourceState))]
public sealed partial class CoreJson : JsonSerializerContext;
