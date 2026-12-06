using System.Buffers;
using System.Buffers.Binary;
using System.IO.Pipes;
using System.Security.Principal;
using System.Text.Json;

namespace Helios.Plugin.Client;

/// <summary>One message from the GPUI desktop shell: its <c>type</c> tag and the whole JSON object.</summary>
public sealed record ShellLinkMessage(string Type, JsonElement Body);

/// <summary>
/// The WinUI hub's connection to the always-on GPUI desktop shell (native/shell/helios-gpui-shell). Frames are a
/// little-endian u32 length and a UTF-8 JSON object tagged by <c>type</c>, mirroring native/crates/helios-ipc/src/shell.rs.
/// The pipe name carries the user's SID and the server's DACL admits only that user; <see cref="PipeOptions.CurrentUserOnly"/>
/// also makes Windows check the server belongs to this user. Unknown message types are passed through, not rejected,
/// so either side can be updated first.
/// </summary>
public sealed class ShellLink : IAsyncDisposable
{
    public const int ProtocolVersion = 1;
    public const int MaxFrameBytes = 64 * 1024;
    public const string PipePrefix = "helios-shell-ipc-";
    public const string ClientName = "helios-hub";

    private readonly Stream _pipe;
    private readonly SemaphoreSlim _writeLock = new(1, 1);
    private readonly CancellationTokenSource _closing = new();
    private Task? _reader;
    private int _closed;

    private ShellLink(Stream pipe) => _pipe = pipe;

    /// <summary>Raised on a thread-pool thread for each message after the handshake.</summary>
    public event Action<ShellLinkMessage>? MessageReceived;

    /// <summary>Raised once when the connection ends.</summary>
    public event Action<Exception?>? Disconnected;

    /// <summary>This user's shell pipe name, without the <c>\\.\pipe\</c> prefix.</summary>
    public static string PipeName()
    {
        using var identity = WindowsIdentity.GetCurrent();
        return PipePrefix + (identity.User?.Value ?? throw new InvalidOperationException("The current user has no SID."));
    }

    /// <summary>Connects to the shell and completes the hello exchange, or throws when it is not running.</summary>
    public static async Task<ShellLink> ConnectAsync(TimeSpan timeout, CancellationToken cancellation,
        string? pipeName = null, Action<ShellLinkMessage>? receive = null)
    {
        var pipe = new NamedPipeClientStream(".", pipeName ?? PipeName(), PipeDirection.InOut,
            PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        try
        {
            await pipe.ConnectAsync((int)timeout.TotalMilliseconds, cancellation).ConfigureAwait(false);
            return await HandshakeAsync(pipe, timeout, cancellation, receive).ConfigureAwait(false);
        }
        catch
        {
            await pipe.DisposeAsync().ConfigureAwait(false);
            throw;
        }
    }

    /// <summary>Runs the handshake over an already-open stream; the link owns it from here.</summary>
    public static async Task<ShellLink> HandshakeAsync(Stream pipe, TimeSpan timeout, CancellationToken cancellation,
        Action<ShellLinkMessage>? receive = null)
    {
        var link = new ShellLink(pipe);
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        deadline.CancelAfter(timeout);
        await link.SendAsync(writer =>
        {
            writer.WriteString("type", "hello");
            writer.WriteNumber("protocol", ProtocolVersion);
            writer.WriteString("client", ClientName);
        }, deadline.Token).ConfigureAwait(false);
        var hello = await ReadFrameAsync(pipe, deadline.Token).ConfigureAwait(false)
            ?? throw new IOException("The desktop shell closed the connection during the handshake.");
        if (hello.Type != "hello" || !hello.Body.TryGetProperty("protocol", out var protocol)
            || !protocol.TryGetInt32(out int version) || version != ProtocolVersion)
            throw new IOException($"The desktop shell answered the handshake with '{hello.Type}', protocol mismatch.");
        link.MessageReceived += receive;
        link._reader = Task.Run(link.ReadLoopAsync);
        return link;
    }

    /// <summary>Completes when the reader stops, even if the connection closed before the caller could subscribe.</summary>
    public Task Completion => _reader!;

    public bool IsConnected => Volatile.Read(ref _closed) == 0;

    public Task SendThemeChangedAsync(CancellationToken cancellation = default) =>
        SendAsync(writer => writer.WriteString("type", "theme_changed"), cancellation);

    public Task SendHubClosingAsync(CancellationToken cancellation = default) =>
        SendAsync(writer => writer.WriteString("type", "hub_closing"), cancellation);

    public Task SendOpenSettingsAsync(string? page, CancellationToken cancellation = default) =>
        SendAsync(writer =>
        {
            writer.WriteString("type", "open_settings");
            if (page is null)
                writer.WriteNull("page");
            else
                writer.WriteString("page", page);
        }, cancellation);

    /// <summary>Writes one frame; <paramref name="fill"/> writes the properties of the message object.</summary>
    public async Task SendAsync(Action<Utf8JsonWriter> fill, CancellationToken cancellation = default)
    {
        var body = new ArrayBufferWriter<byte>(256);
        using (var writer = new Utf8JsonWriter(body))
        {
            writer.WriteStartObject();
            fill(writer);
            writer.WriteEndObject();
        }
        if (body.WrittenCount > MaxFrameBytes)
            throw new InvalidOperationException("The message is larger than a shell frame allows.");
        var frame = new byte[4 + body.WrittenCount];
        BinaryPrimitives.WriteUInt32LittleEndian(frame, (uint)body.WrittenCount);
        body.WrittenSpan.CopyTo(frame.AsSpan(4));
        await _writeLock.WaitAsync(cancellation).ConfigureAwait(false);
        try
        {
            await _pipe.WriteAsync(frame, cancellation).ConfigureAwait(false);
            await _pipe.FlushAsync(cancellation).ConfigureAwait(false);
        }
        finally
        {
            _writeLock.Release();
        }
    }

    /// <summary>Reads one frame, or null at a clean end of stream. Frames that are not a tagged object are skipped.</summary>
    internal static async Task<ShellLinkMessage?> ReadFrameAsync(Stream stream, CancellationToken cancellation)
    {
        var header = new byte[4];
        while (true)
        {
            if (!await FillAsync(stream, header, cancellation).ConfigureAwait(false))
                return null;
            int length = (int)Math.Min(BinaryPrimitives.ReadUInt32LittleEndian(header), int.MaxValue);
            if (length is 0 or > MaxFrameBytes)
                throw new InvalidDataException($"Shell frame of {length} bytes is out of range.");
            var body = new byte[length];
            if (!await FillAsync(stream, body, cancellation).ConfigureAwait(false))
                throw new EndOfStreamException("The shell frame ended early.");
            try
            {
                using var document = JsonDocument.Parse(body);
                if (document.RootElement.ValueKind == JsonValueKind.Object
                    && document.RootElement.TryGetProperty("type", out var type)
                    && type.ValueKind == JsonValueKind.String && type.GetString() is { } tag)
                    return new ShellLinkMessage(tag, document.RootElement.Clone());
            }
            catch (JsonException)
            {
                // Skip a malformed frame; the length prefix keeps the stream in sync.
            }
        }
    }

    private static async Task<bool> FillAsync(Stream stream, byte[] buffer, CancellationToken cancellation)
    {
        int read = 0;
        while (read < buffer.Length)
        {
            int count = await stream.ReadAsync(buffer.AsMemory(read), cancellation).ConfigureAwait(false);
            if (count == 0)
                return read == 0 ? false : throw new EndOfStreamException("The shell frame ended early.");
            read += count;
        }
        return true;
    }

    private async Task ReadLoopAsync()
    {
        Exception? failure = null;
        try
        {
            while (await ReadFrameAsync(_pipe, _closing.Token).ConfigureAwait(false) is { } message)
                MessageReceived?.Invoke(message);
        }
        catch (OperationCanceledException) when (_closing.IsCancellationRequested)
        {
        }
        catch (Exception error)
        {
            failure = error;
        }
        Close(failure);
    }

    private void Close(Exception? failure)
    {
        if (Interlocked.Exchange(ref _closed, 1) != 0)
            return;
        Disconnected?.Invoke(failure);
    }

    public async ValueTask DisposeAsync()
    {
        _closing.Cancel();
        Close(null);
        await _pipe.DisposeAsync().ConfigureAwait(false);
        if (_reader is { } reader)
            await reader.ConfigureAwait(false);
        _closing.Dispose();
        _writeLock.Dispose();
    }
}
