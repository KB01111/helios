using System.Diagnostics;
using System.Security.Principal;
using System.Text.Json;

namespace Helios.Plugin.Client;

public enum CoreStatus
{
    /// <summary>Not started yet: nothing has needed a plugin.</summary>
    Idle,
    Starting,
    Running,
    /// <summary>The backend crashed; the next request restarts it after a short backoff.</summary>
    Restarting,
    /// <summary>Crashed too often, or the executable is missing. Plugins stay off; the shell is unaffected.</summary>
    Unavailable,
}

public sealed record CoreOptions(
    string ExecutablePath,
    string StateDirectory,
    string? BundledPlugins,
    string? UserPlugins,
    bool SafeMode = false,
    string? PipeName = null,
    int IdleExitSeconds = 120);

/// <summary>
/// Starts Helios Core on demand, keeps one connection to it, and restarts it after a crash with exponential
/// backoff. Five crashes within two minutes mark it unavailable until <see cref="Reset"/>, so a broken backend can
/// never take the shell down with it or spin in a restart loop.
/// </summary>
public sealed class CoreSupervisor : IAsyncDisposable
{
    private const int CrashLimit = 5;
    private static readonly TimeSpan CrashWindow = TimeSpan.FromMinutes(2);
    private static readonly TimeSpan MaxBackoff = TimeSpan.FromSeconds(30);

    private readonly CoreOptions _options;
    private readonly SemaphoreSlim _gate = new(1, 1);
    private readonly Queue<DateTimeOffset> _crashes = new();
    private readonly Func<DateTimeOffset> _clock;
    private HeliosCoreClient? _client;
    private Process? _process;
    private DateTimeOffset _retryAfter;
    private bool _disposed;
    private bool _stopping;

    public CoreSupervisor(CoreOptions options, Func<DateTimeOffset>? clock = null)
    {
        _options = options;
        _clock = clock ?? (() => DateTimeOffset.UtcNow);
        PipeName = options.PipeName ?? DefaultPipeName();
    }

    public string PipeName { get; }

    public CoreStatus Status { get; private set; } = CoreStatus.Idle;

    public string? LastError { get; private set; }

    /// <summary>Process id of the running backend, for diagnostics and tests.</summary>
    public int? ProcessId => _process is { HasExited: false } process ? process.Id : null;

    public event Action<CoreStatus>? StatusChanged;

    public event Action<string, JsonElement>? EventReceived;

    /// <summary>The same per-user name helios-core derives: helios-core-&lt;user SID&gt;.</summary>
    public static string DefaultPipeName() =>
        $@"\\.\pipe\helios-core-{WindowsIdentity.GetCurrent().User?.Value ?? throw new InvalidOperationException("No user SID.")}";

    /// <summary>Returns a connected client, starting or restarting Helios Core if needed.</summary>
    public async Task<HeliosCoreClient> GetClientAsync(CancellationToken cancellation = default)
    {
        if (_client is { IsConnected: true } ready)
            return ready;
        await _gate.WaitAsync(cancellation).ConfigureAwait(false);
        try
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            if (_client is { IsConnected: true } connected)
                return connected;
            if (Status == CoreStatus.Unavailable)
                throw new CoreUnavailableException(LastError ?? "Helios Core is unavailable.");
            if (_clock() < _retryAfter)
                throw new CoreUnavailableException("Helios Core is restarting.");

            SetStatus(CoreStatus.Starting);
            try
            {
                _client = await ConnectOrStartAsync(cancellation).ConfigureAwait(false);
            }
            catch (CoreUnavailableException error) when (Status != CoreStatus.Unavailable)
            {
                // A missing executable is already final; a failed start counts towards the crash limit.
                RecordCrash(error.Message);
                throw;
            }
            _client.EventReceived += (topic, payload) => EventReceived?.Invoke(topic, payload);
            _client.Disconnected += OnDisconnected;
            SetStatus(CoreStatus.Running);
            return _client;
        }
        finally
        {
            _gate.Release();
        }
    }

    /// <summary>Calls Helios Core, starting it if needed. Connection failures surface as <see cref="CoreUnavailableException"/>.</summary>
    public async Task<T?> CallAsync<T>(string method, Action<Utf8JsonWriter>? writeParams, System.Text.Json.Serialization.Metadata.JsonTypeInfo<T> type, TimeSpan? timeout = null, CancellationToken cancellation = default)
    {
        var client = await GetClientAsync(cancellation).ConfigureAwait(false);
        return await client.CallAsync(method, writeParams, type, timeout, cancellation).ConfigureAwait(false);
    }

    /// <summary>Lowers or restores the backend's priority with the shell's session policy.</summary>
    public bool ApplyPriority(bool background)
    {
        try
        {
            if (_process is { HasExited: false } process)
            {
                process.PriorityClass = background ? ProcessPriorityClass.BelowNormal : ProcessPriorityClass.Normal;
                return process.PriorityClass == (background ? ProcessPriorityClass.BelowNormal : ProcessPriorityClass.Normal);
            }
        }
        catch (Exception error) when (error is InvalidOperationException or System.ComponentModel.Win32Exception)
        {
            LastError = error.Message;
        }
        return false;
    }

    /// <summary>Clears the crash history after the user asks to try again.</summary>
    public void Reset()
    {
        _crashes.Clear();
        _retryAfter = default;
        LastError = null;
        if (Status == CoreStatus.Unavailable)
            SetStatus(CoreStatus.Idle);
    }

    private async Task<HeliosCoreClient> ConnectOrStartAsync(CancellationToken cancellation)
    {
        // An instance may already be running (started earlier, or by another Helios window). Reuse it.
        try
        {
            return await HeliosCoreClient.ConnectAsync(PipeName, TimeSpan.FromMilliseconds(100), cancellation).ConfigureAwait(false);
        }
        catch (CoreUnavailableException)
        {
        }
        if (!File.Exists(_options.ExecutablePath))
        {
            SetStatus(CoreStatus.Unavailable, "Helios Core is not installed with this build.");
            throw new CoreUnavailableException(LastError!);
        }
        StartProcess();
        var started = Stopwatch.StartNew();
        while (true)
        {
            try
            {
                return await HeliosCoreClient.ConnectAsync(PipeName, TimeSpan.FromMilliseconds(250), cancellation).ConfigureAwait(false);
            }
            catch (CoreUnavailableException) when (started.Elapsed < TimeSpan.FromSeconds(5) && _process is { HasExited: false })
            {
                await Task.Delay(50, cancellation).ConfigureAwait(false);
            }
            catch (CoreUnavailableException error)
            {
                string reason = _process is { HasExited: true } exited ? $"Helios Core exited with code {exited.ExitCode}." : "Helios Core did not start in time.";
                KillProcess();
                throw new CoreUnavailableException(reason, error);
            }
        }
    }

    private void StartProcess()
    {
        var start = new ProcessStartInfo(_options.ExecutablePath)
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            WorkingDirectory = Path.GetDirectoryName(_options.ExecutablePath)!,
        };
        start.ArgumentList.Add("--state");
        start.ArgumentList.Add(_options.StateDirectory);
        start.ArgumentList.Add("--pipe");
        start.ArgumentList.Add(PipeName);
        start.ArgumentList.Add("--parent-pid");
        start.ArgumentList.Add(Environment.ProcessId.ToString(System.Globalization.CultureInfo.InvariantCulture));
        start.ArgumentList.Add("--idle-exit-secs");
        start.ArgumentList.Add(_options.IdleExitSeconds.ToString(System.Globalization.CultureInfo.InvariantCulture));
        if (_options.BundledPlugins is { } bundled)
        {
            start.ArgumentList.Add("--bundled-plugins");
            start.ArgumentList.Add(bundled);
        }
        if (_options.UserPlugins is { } user)
        {
            start.ArgumentList.Add("--user-plugins");
            start.ArgumentList.Add(user);
        }
        if (_options.SafeMode)
            start.ArgumentList.Add("--safe-mode");
        _process?.Dispose();
        _process = Process.Start(start) ?? throw new CoreUnavailableException("Windows did not start Helios Core.");
    }

    private void OnDisconnected(Exception? reason)
    {
        if (_disposed || _stopping)
            return;
        // Idle exit is a clean disconnect with the process gone and exit code 0; anything else is a crash.
        bool clean = _process is { HasExited: true, ExitCode: 0 } || (_process is null && reason is null);
        if (clean)
            SetStatus(CoreStatus.Idle);
        else
            RecordCrash(reason?.Message ?? "Helios Core stopped unexpectedly.");
    }

    private void RecordCrash(string reason)
    {
        var now = _clock();
        _crashes.Enqueue(now);
        while (_crashes.Count > 0 && now - _crashes.Peek() > CrashWindow)
            _crashes.Dequeue();
        if (_crashes.Count >= CrashLimit)
        {
            SetStatus(CoreStatus.Unavailable, $"Helios Core stopped {CrashLimit} times in two minutes and was turned off. {reason}");
            return;
        }
        var backoff = TimeSpan.FromSeconds(Math.Min(MaxBackoff.TotalSeconds, Math.Pow(2, _crashes.Count - 1)));
        _retryAfter = now + backoff;
        SetStatus(CoreStatus.Restarting, reason);
    }

    private void SetStatus(CoreStatus status, string? error = null)
    {
        if (error is not null)
            LastError = error;
        if (Status == status)
            return;
        Status = status;
        StatusChanged?.Invoke(status);
    }

    private void KillProcess()
    {
        try
        {
            if (_process is { HasExited: false } process)
                process.Kill();
        }
        catch (Exception error) when (error is InvalidOperationException or System.ComponentModel.Win32Exception)
        {
        }
    }

    /// <summary>Asks Helios Core to shut down, then makes sure it is gone.</summary>
    public async ValueTask DisposeAsync()
    {
        if (_disposed)
            return;
        _stopping = true;
        if (_client is { IsConnected: true } client)
        {
            try
            {
                await client.CallAsync("shutdown", null, TimeSpan.FromSeconds(1)).ConfigureAwait(false);
            }
            catch (Exception error) when (error is CoreException or CoreUnavailableException or OperationCanceledException)
            {
            }
        }
        _disposed = true;
        if (_client is not null)
            await _client.DisposeAsync().ConfigureAwait(false);
        if (_process is { } process)
        {
            using var wait = new CancellationTokenSource(TimeSpan.FromSeconds(2));
            try
            {
                await process.WaitForExitAsync(wait.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                KillProcess();
            }
            process.Dispose();
        }
        _gate.Dispose();
    }
}
