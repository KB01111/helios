using Helios.Library;
using Helios.Plugin.Client;
using System.Text.Json;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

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
    /// <summary>Helios Desktop's tiling, as the last <c>tiling</c> message from that connection said.</summary>
    private (ShellLink Link, ShellTilingState State)? _desktopTiling;
    private bool _shellProjectsLoaded;
    private bool _shellProjectsLoadFailed;
    private readonly Queue<ShellProjectEdit> _pendingShellProjects = new();
    private sealed record ShellProjectEdit(ShellLink Link, ulong? RequestId, string Root, bool Pin);

    private string ShellThemePath => Path.Combine(_window.DataDirectory, ShellThemeFile.FileName);

    private void OpenDesktopShellClicked(object sender, RoutedEventArgs args) => OpenDesktopWindow();

    private async void OpenDesktopWindow()
    {
        if (_shellLink is { IsConnected: true } link)
        {
            bool sent = await SendToShellAsync(token => link.SendAsync(writer =>
            {
                writer.WriteString("type", "show");
                writer.WriteBoolean("windowed", true);
            }, token));
            if (sent || _closed)
                return;
        }
        if (!DesktopShellStartup.TryOpen(out string? error))
            Status.Text = error;
    }

    private async void DesktopStartupSettingsClicked(object sender, RoutedEventArgs args)
    {
        try
        {
            if (!await global::Windows.System.Launcher.LaunchUriAsync(new Uri("ms-settings:startupapps")))
                Status.Text = "Could not open Windows startup settings.";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not open Windows startup settings. {error.Message}";
        }
    }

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
        AdoptDesktopPalette(out _); // Apply the shared palette before the first paint.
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
    /// Follows theme.json's preset, and takes the accent from it when it differs from the hub's, or seeds the file from
    /// the hub's accent when it has none. Runs once the library has loaded (persisting needs the store) and on every change on disk.
    /// </summary>
    private void AdoptShellAccent(bool startup = false)
    {
        if (_closed)
            return;
        if (!AdoptDesktopPalette(out string? accent) || _store is null)
            return;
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
                var connected = new TaskCompletionSource<ShellLink>(TaskCreationOptions.RunContinuationsAsynchronously);
                link = await ShellLink.ConnectAsync(ShellConnectTimeout, cancellation,
                    receive: message => DispatcherQueue.TryEnqueue(async () => OnShellMessage(await connected.Task, message)))
                    .ConfigureAwait(false);
                _shellLink = link;
                connected.SetResult(link);
                await link.Completion.WaitAsync(cancellation).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (cancellation.IsCancellationRequested)
            {
                return;
            }
            catch (Exception error) when (error is IOException or TimeoutException or UnauthorizedAccessException
                or InvalidOperationException or InvalidDataException or OperationCanceledException)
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

    private void OnShellMessage(ShellLink link, ShellLinkMessage message)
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
            case "tiling":
                if (ShellTilingState.Read(message.Body) is { } tiling
                    && ShellTilingState.Replaces(_desktopTiling?.State, _desktopTiling is { } known && ReferenceEquals(known.Link, link), tiling))
                {
                    _desktopTiling = (link, tiling);
                    RenderTilingStatus();
                }
                break;
            case "theme_changed":
                RestartShellThemeDelay(); // The watcher normally catches it first; this covers a missed event.
                break;
            case "workspace_edit":
                _ = ApplyWorkspaceEditAsync(link, message.Body);
                break;
            case "pin_folder":
            case "unpin_folder":
                ulong? requestId = message.Body.TryGetProperty("request_id", out var id)
                    && id.ValueKind == JsonValueKind.Number && id.TryGetUInt64(out ulong valueId) ? valueId : null;
                if (!message.Body.TryGetProperty("path", out var path) || path.ValueKind != JsonValueKind.String
                    || Workspace.NormalizeProjectRoot(path.GetString()) is not { } root)
                {
                    _ = ReplyToProjectEditAsync(link, requestId, "Choose a project folder on a Windows drive.");
                    break;
                }

                var edit = new ShellProjectEdit(link, requestId, root, message.Type == "pin_folder");
                if (_shellProjectsLoaded)
                    _ = ApplyShellProjectEditAsync(edit);
                else if (_shellProjectsLoadFailed)
                    _ = ReplyToProjectEditAsync(link, requestId,
                        "Could not load projects in Helios Launcher.");
                else if (_pendingShellProjects.Count < 32)
                    _pendingShellProjects.Enqueue(edit);
                else
                    _ = ReplyToProjectEditAsync(link, requestId,
                        "Helios Launcher is busy loading projects. Try the project edit again.", retryable: true);
                break;
        }
    }

    private async Task ApplyWorkspaceEditAsync(ShellLink link, JsonElement body)
    {
        if (!body.TryGetProperty("request_id", out var request) || request.ValueKind != JsonValueKind.Number
            || !request.TryGetUInt64(out ulong requestId))
            return;
        string? Read(string key) => body.TryGetProperty(key, out var item) && item.ValueKind == JsonValueKind.String
            ? item.GetString() : null;
        string? id = Read("id");
        string? name = Read("name")?.Trim();
        string? operation = Read("operation");
        string? error = null;
        var list = _workspaces.ToList();
        int index = list.FindIndex(w => w.Id == id && w.ProjectRoot is null);
        if (!_shellProjectsLoaded || _closed || !ReferenceEquals(link, _shellLink))
            error = "Helios Launcher is not ready.";
        else if (operation is "create" or "rename" &&
            (string.IsNullOrEmpty(name) || name.Length > Workspace.MaxNameLength || name.Any(char.IsControl)))
            error = "Choose a workspace name of 1 to 48 characters.";
        else if (operation == "create")
        {
            id = Workspace.NewId("Workspace", list.Select(w => w.Id));
            list.Add(new Workspace(id, name!, Workspace.Icons[0], []));
        }
        else if (index < 0)
            error = "Unknown workspace.";
        else if (operation == "rename")
            list[index] = list[index] with { Name = name! };
        else if (operation == "delete")
            list.RemoveAt(index);
        else if (operation is "earlier" or "later")
        {
            int step = operation == "earlier" ? -1 : 1;
            int other = index + step;
            while (other >= 0 && other < list.Count && list[other].ProjectRoot is not null)
                other += step;
            if (other < 0 || other >= list.Count)
                error = "Workspace is already at that end.";
            else
                (list[index], list[other]) = (list[other], list[index]);
        }
        else
            error = "Unknown workspace action.";

        if (error is null && !await SaveWorkspaces(list))
            error = "Could not save workspaces.";
        await SendToShellAsync(token => link.SendAsync(writer =>
        {
            writer.WriteString("type", "workspace_edit_result");
            writer.WriteNumber("request_id", requestId);
            writer.WriteString("id", id);
            writer.WriteString("error", error);
        }, token));
    }

    private async Task ApplyShellProjectEditAsync(ShellProjectEdit edit)
    {
        // An edit queued during initialization can be replayed by a new connection.
        if (_store is not { } store || !edit.Link.IsConnected)
            return;

        bool matches(Workspace workspace) =>
            string.Equals(workspace.ProjectRoot, edit.Root, StringComparison.OrdinalIgnoreCase);
        bool saved;
        if (_workspaces.Any(matches) == edit.Pin)
        {
            // In-memory changes are optimistic. A duplicate of an unsaved edit must still reach SQLite.
            saved = await SaveWorkspaceSnapshotAsync(store, _workspaces,
                persisted => persisted.Any(matches) == edit.Pin);
        }
        else if (edit.Pin)
        {
            saved = await SaveWorkspaces((Workspace[])[.. _workspaces, ShellProjectFile.CreateProject(_workspaces, edit.Root)]);
        }
        else
        {
            saved = await SaveWorkspaces(_workspaces.Select(workspace =>
                matches(workspace) ? workspace with { ProjectRoot = null } : workspace).ToArray());
        }

        await ReplyToProjectEditAsync(edit.Link, edit.RequestId,
            saved ? null : "Could not save the project edit in Helios Launcher. Try again.", retryable: !saved);
    }

    private Task ReplyToProjectEditAsync(ShellLink link, ulong? requestId, string? error, bool retryable = false)
    {
        if (error is not null && !_closed)
            Status.Text = error;
        if (requestId is not { } id)
            return Task.CompletedTask; // Older shells do not expect a reply.
        return SendToShellAsync(token => link.SendAsync(writer =>
        {
            writer.WriteString("type", "project_edit_result");
            writer.WriteNumber("request_id", id);
            writer.WriteString("error", error);
            writer.WriteBoolean("retryable", retryable);
        }, token));
    }

    private void PublishShellProjects()
    {
        if (_shellProjectsLoaded && _store is { } store)
            _ = PublishShellProjectsAsync(store);
    }

    private async Task PublishShellProjectsAsync(LibraryStore store)
    {
        await _libraryWrites.WaitAsync();
        try
        {
            var coding = PersistedCodingApp;
            await Task.Run(() => ShellProjectFile.Write(_window.DataDirectory, store.ReadWorkspaces(), coding, store.ReadGames()));
        }
        catch (Exception error) when (IsLocalError(error))
        {
            if (!_closed)
                Status.Text = $"Could not update Helios Desktop projects. {error.Message}";
        }
        finally
        {
            _libraryWrites.Release();
        }
    }

    private static async Task<bool> SendToShellAsync(Func<CancellationToken, Task> send)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(1));
        try
        {
            await send(timeout.Token).ConfigureAwait(false);
            return true;
        }
        catch (Exception error) when (error is IOException or OperationCanceledException or ObjectDisposedException)
        {
            // The shell went away; the link loop reconnects.
            return false;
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
