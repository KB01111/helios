using Helios.Library;
using Helios.Plugin.Client;
using Microsoft.UI.Dispatching;

namespace Helios_Launcher;

/// <summary>
/// The hub's link to the always-on GPUI desktop shell (native/shell/helios-gpui-shell). The shell opens Settings here
/// over its named pipe (or with helios-launcher://settings/&lt;page&gt; when no hub is running), and both sides share
/// theme.json in the data folder: it is canonical, so the hub adopts its accent at startup and when it changes on
/// disk, and writes it back whenever the player picks an accent here. Writing only on a real change keeps the two
/// watchers from echoing each other.
/// </summary>
public sealed partial class Dashboard
{
    private static readonly TimeSpan ShellConnectTimeout = TimeSpan.FromMilliseconds(500);
    private static readonly TimeSpan ShellRetryDelay = TimeSpan.FromSeconds(10);

    private readonly CancellationTokenSource _shellCancellation = new();
    private readonly DispatcherQueueTimer _shellThemeDelay = DispatcherQueue.GetForCurrentThread().CreateTimer();
    private FileSystemWatcher? _shellThemeWatcher;
    private ShellLink? _shellLink;

    private string ShellThemePath => Path.Combine(_window.DataDirectory, ShellThemeFile.FileName);

    private void InitializeShellHub()
    {
        _shellThemeDelay.Interval = TimeSpan.FromMilliseconds(150); // Editors save in bursts.
        _shellThemeDelay.IsRepeating = false;
        _shellThemeDelay.Tick += (_, _) => AdoptShellAccent();
        try
        {
            Directory.CreateDirectory(_window.DataDirectory);
            _shellThemeWatcher = new FileSystemWatcher(_window.DataDirectory, ShellThemeFile.FileName)
            {
                NotifyFilter = NotifyFilters.LastWrite | NotifyFilters.FileName | NotifyFilters.Size,
            };
            FileSystemEventHandler changed = (_, _) => DispatcherQueue.TryEnqueue(RestartShellThemeDelay);
            _shellThemeWatcher.Changed += changed;
            _shellThemeWatcher.Created += changed;
            _shellThemeWatcher.Renamed += (_, _) => DispatcherQueue.TryEnqueue(RestartShellThemeDelay);
            _shellThemeWatcher.EnableRaisingEvents = true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException)
        {
            System.Diagnostics.Debug.WriteLine(error); // No live sync; startup adoption still works.
        }
        _window.Closed += (_, _) => CloseShellHub();
        _ = MaintainShellLinkAsync(_shellCancellation.Token);
    }

    private void RestartShellThemeDelay()
    {
        if (_closed)
            return;
        _shellThemeDelay.Stop();
        _shellThemeDelay.Start();
    }

    /// <summary>
    /// Takes the accent from theme.json when it differs from the hub's, or seeds the file from the hub's accent when it
    /// has none. Runs once the library has loaded (persisting needs the store) and on every change on disk.
    /// </summary>
    private void AdoptShellAccent(bool startup = false)
    {
        if (_closed || _store is null)
            return;
        string? accent = ShellThemeFile.ReadAccent(ShellThemePath);
        // The shell seeds theme.json with its built-in default on first run. At startup an untouched default does not
        // override an accent the player saved here; a later change on disk is a real choice and is adopted.
        if (accent is null || (startup && accent.Equals(ShellThemeFile.ShellDefaultAccent, StringComparison.OrdinalIgnoreCase)))
            WriteShellTheme(_theme.Accent);
        else if (!accent.Equals(_theme.Accent, StringComparison.OrdinalIgnoreCase))
            ApplyTheme(_theme with { Accent = accent, Name = "Custom" }, persist: true);
    }

    /// <summary>Called by <see cref="ApplyTheme"/> for choices the player makes here.</summary>
    private void WriteShellTheme(string accent)
    {
        if (ShellThemeFile.WriteAccent(ShellThemePath, accent) && _shellLink is { IsConnected: true } link)
            _ = SendToShellAsync(link.SendThemeChangedAsync);
    }

    /// <summary>Connects whenever the shell is running; it may start before or after the hub, or restart.</summary>
    private async Task MaintainShellLinkAsync(CancellationToken cancellation)
    {
        while (!cancellation.IsCancellationRequested)
        {
            ShellLink? link = null;
            try
            {
                link = await ShellLink.ConnectAsync(ShellConnectTimeout, cancellation).ConfigureAwait(false);
                var ended = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                link.Disconnected += _ => ended.TrySetResult();
                link.MessageReceived += message => DispatcherQueue.TryEnqueue(() => OnShellMessage(message));
                _shellLink = link;
                await ended.Task.WaitAsync(cancellation).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (cancellation.IsCancellationRequested)
            {
                return;
            }
            catch (Exception error) when (error is IOException or TimeoutException or UnauthorizedAccessException
                or InvalidOperationException or InvalidDataException)
            {
                // The shell is not running (or is another version). Try again later.
            }
            finally
            {
                if (link is not null)
                {
                    if (ReferenceEquals(_shellLink, link))
                        _shellLink = null;
                    await link.DisposeAsync().ConfigureAwait(false);
                }
            }
            try
            {
                await Task.Delay(ShellRetryDelay, cancellation).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                return;
            }
        }
    }

    private void OnShellMessage(ShellLinkMessage message)
    {
        if (_closed)
            return;
        switch (message.Type)
        {
            case "open_settings":
                string? page = message.Body.TryGetProperty("page", out var value) && value.ValueKind == System.Text.Json.JsonValueKind.String
                    ? value.GetString() : null;
                _window.BringToFront(LaunchRequest.ForSettings(page));
                break;
            case "theme_changed":
                RestartShellThemeDelay(); // The watcher normally catches it first; this covers a missed event.
                break;
        }
    }

    private static async Task SendToShellAsync(Func<CancellationToken, Task> send)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(1));
        try
        {
            await send(timeout.Token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is IOException or OperationCanceledException or ObjectDisposedException)
        {
            // The shell went away; the link loop reconnects.
        }
    }

    private void CloseShellHub()
    {
        _shellThemeDelay.Stop();
        _shellThemeWatcher?.Dispose();
        _shellThemeWatcher = null;
        if (_shellLink is { IsConnected: true } link)
        {
            // Best effort and bounded: the window is closing, so do not wait on the shell.
            _ = SendToShellAsync(link.SendHubClosingAsync).ContinueWith(_ => _shellCancellation.Cancel(), TaskScheduler.Default);
        }
        else
        {
            _shellCancellation.Cancel();
        }
    }
}
