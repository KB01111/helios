using System.Collections.Concurrent;
using System.IO.Pipes;
using System.Text.Json;
using System.Text.Json.Serialization.Metadata;

namespace Helios.Plugin.Client;

/// <summary>
/// One connection to Helios Core. Thread-safe. Requests are correlated by id, bounded in number, time out on both
/// sides, and send a cancel frame when the caller gives up. Rendering never goes through here: the shell asks for
/// a widget, then animates it locally.
/// </summary>
public sealed class HeliosCoreClient : IAsyncDisposable
{
    public const int MaxPending = 32;
    public static readonly TimeSpan DefaultTimeout = TimeSpan.FromSeconds(5);

    private readonly NamedPipeClientStream _pipe;
    private readonly ConcurrentDictionary<ulong, TaskCompletionSource<JsonElement>> _pending = new();
    private readonly SemaphoreSlim _writeLock = new(1, 1);
    private readonly CancellationTokenSource _closing = new();
    private readonly Task _reader;
    private long _nextId;
    private int _closed;

    private HeliosCoreClient(NamedPipeClientStream pipe)
    {
        _pipe = pipe;
        _reader = Task.Run(ReadLoopAsync);
    }

    /// <summary>Raised on a thread-pool thread for each subscribed event.</summary>
    public event Action<string, JsonElement>? EventReceived;

    /// <summary>Raised once when the connection ends, for whatever reason.</summary>
    public event Action<Exception?>? Disconnected;

    public bool IsConnected => Volatile.Read(ref _closed) == 0 && _pipe.IsConnected;

    public HelloResult? Server { get; private set; }

    /// <summary>
    /// Connects and performs the version handshake. <see cref="PipeOptions.CurrentUserOnly"/> makes Windows verify the
    /// pipe belongs to this user, so another account cannot impersonate Helios Core.
    /// </summary>
    public static async Task<HeliosCoreClient> ConnectAsync(string pipePath, TimeSpan timeout, CancellationToken cancellation)
    {
        string name = pipePath.StartsWith(@"\\.\pipe\", StringComparison.OrdinalIgnoreCase) ? pipePath[@"\\.\pipe\".Length..] : pipePath;
        var pipe = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        try
        {
            await pipe.ConnectAsync((int)timeout.TotalMilliseconds, cancellation).ConfigureAwait(false);
        }
        catch (Exception error) when (error is TimeoutException or IOException or UnauthorizedAccessException)
        {
            await pipe.DisposeAsync().ConfigureAwait(false);
            throw new CoreUnavailableException("Helios Core is not running.", error);
        }
        var client = new HeliosCoreClient(pipe);
        try
        {
            client.Server = await client.CallAsync("hello", writer =>
            {
                writer.WriteStartObject();
                writer.WriteNumber("protocol", Protocol.Version);
                writer.WriteString("client", "helios-shell");
                writer.WriteEndObject();
            }, CoreJson.Default.HelloResult, timeout, cancellation).ConfigureAwait(false);
            return client;
        }
        catch
        {
            await client.DisposeAsync().ConfigureAwait(false);
            throw;
        }
    }

    /// <summary>Sends a request and deserializes its result. A JSON null result (no widget, say) gives null.</summary>
    public async Task<T?> CallAsync<T>(string method, Action<Utf8JsonWriter>? writeParams, JsonTypeInfo<T> type, TimeSpan? timeout = null, CancellationToken cancellation = default)
    {
        var result = await CallAsync(method, writeParams, timeout, cancellation).ConfigureAwait(false);
        return result.ValueKind is JsonValueKind.Null or JsonValueKind.Undefined ? default : result.Deserialize(type);
    }

    /// <summary>Sends a request and returns its <c>ok</c> value. Throws <see cref="CoreException"/> for error answers.</summary>
    public async Task<JsonElement> CallAsync(string method, Action<Utf8JsonWriter>? writeParams, TimeSpan? timeout = null, CancellationToken cancellation = default)
    {
        if (!IsConnected)
            throw new CoreUnavailableException("The connection to Helios Core is closed.");
        if (_pending.Count >= MaxPending)
            throw new CoreException(new CoreError(CoreErrorCode.Busy, "Too many Helios Core requests are waiting."));

        var limit = timeout ?? DefaultTimeout;
        ulong id = (ulong)Interlocked.Increment(ref _nextId);
        var answer = new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously);
        _pending[id] = answer;
        try
        {
            await WriteAsync(Protocol.Request(id, method, (int)limit.TotalMilliseconds, writeParams), cancellation).ConfigureAwait(false);
            // The server enforces the same deadline; the client waits a little longer for its timeout answer.
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation, _closing.Token);
            deadline.CancelAfter(limit + TimeSpan.FromMilliseconds(500));
            try
            {
                return await answer.Task.WaitAsync(deadline.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (!answer.Task.IsCompleted)
            {
                if (_closing.IsCancellationRequested)
                    throw new CoreUnavailableException("The connection to Helios Core closed.");
                // Tell the server to stop waiting too. Best effort: the connection may already be gone.
                try
                {
                    await WriteAsync(Protocol.Cancel(id), CancellationToken.None).ConfigureAwait(false);
                }
                catch (Exception error) when (error is IOException or ObjectDisposedException or CoreUnavailableException)
                {
                }
                if (cancellation.IsCancellationRequested)
                    throw;
                throw new CoreException(new CoreError(CoreErrorCode.Timeout, $"Helios Core did not answer {method} in time."));
            }
        }
        finally
        {
            _pending.TryRemove(id, out _);
        }
    }

    private async Task WriteAsync(byte[] body, CancellationToken cancellation)
    {
        var frame = Protocol.Frame(body);
        await _writeLock.WaitAsync(cancellation).ConfigureAwait(false);
        try
        {
            await _pipe.WriteAsync(frame, cancellation).ConfigureAwait(false);
            await _pipe.FlushAsync(cancellation).ConfigureAwait(false);
        }
        catch (Exception error) when (error is IOException or ObjectDisposedException)
        {
            Close(error);
            throw new CoreUnavailableException("The connection to Helios Core closed.", error);
        }
        finally
        {
            _writeLock.Release();
        }
    }

    private async Task ReadLoopAsync()
    {
        Exception? failure = null;
        try
        {
            while (!_closing.IsCancellationRequested)
            {
                var body = await Protocol.ReadFrameAsync(_pipe, _closing.Token).ConfigureAwait(false);
                if (body is null)
                    break;
                switch (Protocol.Parse(body))
                {
                    case Incoming.Response { Id: 0, Error: { } error }:
                        // A connection-level error (a malformed frame from us). Nothing to correlate.
                        System.Diagnostics.Debug.WriteLine($"Helios Core: {error.Message}");
                        break;
                    case Incoming.Response response when _pending.TryGetValue(response.Id, out var answer):
                        if (response.Error is { } problem)
                            answer.TrySetException(new CoreException(problem));
                        else
                            answer.TrySetResult(response.Ok ?? default);
                        break;
                    case Incoming.Event e:
                        EventReceived?.Invoke(e.Topic, e.Payload);
                        break;
                }
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception error) when (error is IOException or InvalidDataException or JsonException or KeyNotFoundException or InvalidOperationException or ObjectDisposedException)
        {
            failure = error;
        }
        Close(failure);
    }

    private void Close(Exception? reason)
    {
        if (Interlocked.Exchange(ref _closed, 1) != 0)
            return;
        _closing.Cancel();
        foreach (var answer in _pending.Values)
            answer.TrySetException(new CoreUnavailableException("The connection to Helios Core closed.", reason));
        try
        {
            _pipe.Dispose();
        }
        catch (IOException)
        {
        }
        Disconnected?.Invoke(reason);
    }

    public async ValueTask DisposeAsync()
    {
        Close(null);
        try
        {
            await _reader.ConfigureAwait(false);
        }
        catch (Exception error) when (error is OperationCanceledException or IOException or ObjectDisposedException)
        {
        }
        _writeLock.Dispose();
        _closing.Dispose();
    }
}
