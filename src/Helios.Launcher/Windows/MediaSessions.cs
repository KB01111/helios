using System.Runtime.InteropServices;
using Windows.Media.Control;
using Windows.Storage.Streams;

namespace Helios_Launcher.Windows;

/// <summary>What is playing, as Windows reports it.</summary>
internal sealed record MediaSnapshot(
    string Title,
    string Artist,
    string SourceApp,
    bool IsPlaying,
    bool CanPlayPause,
    bool CanNext,
    bool CanPrevious,
    double? Progress,
    IRandomAccessStreamReference? Thumbnail);

/// <summary>
/// Helios Music's built-in provider: the Windows Global System Media Transport Controls session manager, which every
/// player that integrates with the Windows media overlay reports to (Spotify, Apple Music, browsers, VLC, Media
/// Player and others). Driven by Windows events, never polled. Stays in C# because it is a WinRT API.
/// </summary>
internal sealed partial class MediaSessions : IDisposable
{
    private GlobalSystemMediaTransportControlsSessionManager? _manager;
    private GlobalSystemMediaTransportControlsSession? _session;
    private int _version;
    private bool _disposed;

    /// <summary>Raised on a background thread whenever the session, track or playback state changes.</summary>
    internal event Action? Changed;

    internal bool Available => _manager is not null;

    internal MediaSnapshot? Current { get; private set; }

    /// <summary>Connects to the session manager. False when this Windows build or session does not provide it.</summary>
    internal async Task<bool> StartAsync()
    {
        try
        {
            _manager = await GlobalSystemMediaTransportControlsSessionManager.RequestAsync();
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException or InvalidOperationException)
        {
            System.Diagnostics.Debug.WriteLine($"Media sessions unavailable: {error.Message}");
            return false;
        }
        if (_disposed)
            return false;
        _manager.CurrentSessionChanged += (_, _) => _ = AttachAsync();
        await AttachAsync();
        return true;
    }

    private async Task AttachAsync()
    {
        if (_manager is null || _disposed)
            return;
        var next = _manager.GetCurrentSession();
        if (!ReferenceEquals(next, _session))
        {
            if (_session is { } old)
            {
                old.MediaPropertiesChanged -= SessionChanged;
                old.PlaybackInfoChanged -= SessionChanged;
                old.TimelinePropertiesChanged -= SessionChanged;
            }
            _session = next;
            if (next is not null)
            {
                next.MediaPropertiesChanged += SessionChanged;
                next.PlaybackInfoChanged += SessionChanged;
                next.TimelinePropertiesChanged += SessionChanged;
            }
        }
        await RefreshAsync();
    }

    private void SessionChanged(GlobalSystemMediaTransportControlsSession sender, object args) => _ = RefreshAsync();

    private async Task RefreshAsync()
    {
        int version = Interlocked.Increment(ref _version);
        var session = _session;
        MediaSnapshot? snapshot = null;
        if (session is not null)
        {
            try
            {
                var properties = await session.TryGetMediaPropertiesAsync();
                var playback = session.GetPlaybackInfo();
                var timeline = session.GetTimelineProperties();
                var controls = playback.Controls;
                double? progress = null;
                var length = timeline.EndTime - timeline.StartTime;
                if (length > TimeSpan.FromSeconds(1) && controls.IsPlaybackPositionEnabled)
                    progress = Math.Clamp((timeline.Position - timeline.StartTime) / length, 0, 1);
                if (!string.IsNullOrWhiteSpace(properties.Title))
                    snapshot = new MediaSnapshot(
                        properties.Title.Trim(),
                        string.IsNullOrWhiteSpace(properties.Artist) ? properties.AlbumArtist ?? string.Empty : properties.Artist,
                        session.SourceAppUserModelId ?? string.Empty,
                        playback.PlaybackStatus == GlobalSystemMediaTransportControlsSessionPlaybackStatus.Playing,
                        controls.IsPlayPauseToggleEnabled || controls.IsPlayEnabled || controls.IsPauseEnabled,
                        controls.IsNextEnabled,
                        controls.IsPreviousEnabled,
                        progress,
                        properties.Thumbnail);
            }
            catch (Exception error) when (error is COMException or InvalidOperationException or UnauthorizedAccessException)
            {
                // The player went away mid-read; the next event brings the new state.
                System.Diagnostics.Debug.WriteLine(error.Message);
            }
        }
        // Events can overlap; only the latest refresh wins.
        if (version != Volatile.Read(ref _version) || _disposed)
            return;
        Current = snapshot;
        Changed?.Invoke();
    }

    internal Task<bool> TogglePlayPauseAsync() => Try(session => session.TryTogglePlayPauseAsync().AsTask());

    internal Task<bool> NextAsync() => Try(session => session.TrySkipNextAsync().AsTask());

    internal Task<bool> PreviousAsync() => Try(session => session.TrySkipPreviousAsync().AsTask());

    private async Task<bool> Try(Func<GlobalSystemMediaTransportControlsSession, Task<bool>> action)
    {
        if (_session is not { } session)
            return false;
        try
        {
            return await action(session);
        }
        catch (Exception error) when (error is COMException or InvalidOperationException)
        {
            return false;
        }
    }

    /// <summary>A friendly player name from its app id: "Spotify.exe" → "Spotify", a package id → its name part.</summary>
    internal static string DisplayName(string appId)
    {
        if (string.IsNullOrEmpty(appId))
            return "Media";
        string name = appId.Contains('!') ? appId[(appId.IndexOf('!') + 1)..] : appId;
        if (name.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
            name = name[..^4];
        if (appId.Contains('_') && appId.Contains('!'))
            name = appId[..appId.IndexOf('_')].Split('.').Last();
        return name.Length == 0 ? "Media" : name;
    }

    /// <summary>Brings the player forward: packaged apps by app id, desktop apps through their open window.</summary>
    internal static bool OpenPlayer(string appId)
    {
        if (string.IsNullOrEmpty(appId))
            return false;
        if (appId.Contains('!'))
        {
            GameLaunch.Open("explorer.exe", null, $@"shell:AppsFolder\{appId}");
            return true;
        }
        string exe = Path.GetFileName(appId);
        var window = TaskWindows.List(new HashSet<nint>(), limit: 64)
            .FirstOrDefault(task => string.Equals(Path.GetFileName(task.ProcessPath), exe, StringComparison.OrdinalIgnoreCase));
        return window is not null && TaskWindows.Activate(window.Handle);
    }

    public void Dispose()
    {
        _disposed = true;
        if (_session is { } session)
        {
            session.MediaPropertiesChanged -= SessionChanged;
            session.PlaybackInfoChanged -= SessionChanged;
            session.TimelinePropertiesChanged -= SessionChanged;
        }
        _session = null;
        _manager = null;
    }
}
