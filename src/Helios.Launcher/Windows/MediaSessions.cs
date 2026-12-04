using System.Runtime.InteropServices;
using Helios.Library;
using Microsoft.UI.Dispatching;
using Windows.Media.Control;
using Windows.Storage.Streams;
using PlaybackStatus = Windows.Media.Control.GlobalSystemMediaTransportControlsSessionPlaybackStatus;

namespace Helios_Launcher.Windows;

/// <summary>One Windows media item with the capabilities and timeline of its current session.</summary>
internal sealed record MediaSnapshot(
    long TrackId,
    string Title,
    string Artist,
    string SourceApp,
    PlaybackStatus Status,
    bool CanPlayPause,
    bool CanNext,
    bool CanPrevious,
    MediaTimeline? Timeline,
    IRandomAccessStreamReference? Thumbnail)
{
    internal bool IsPlaying => Status == PlaybackStatus.Playing;

    internal string StatusLabel => Status switch
    {
        PlaybackStatus.Playing => "Playing",
        PlaybackStatus.Paused => "Paused",
        PlaybackStatus.Changing => "Loading",
        PlaybackStatus.Stopped => "Stopped",
        _ => "Ready",
    };
}

/// <summary>Windows Global System Media Transport Controls. State and subscriptions belong to the UI dispatcher.</summary>
internal sealed class MediaSessions(DispatcherQueue dispatcher) : IDisposable
{
    private GlobalSystemMediaTransportControlsSessionManager? _manager;
    private GlobalSystemMediaTransportControlsSession? _session;
    private Track? _track;
    private long _trackId;
    private int _metadataRequest;
    private bool _disposed;

    private sealed record Track(string Title, string Artist, string Album, int Number, IRandomAccessStreamReference? Thumbnail);

    internal event Action? Changed;

    internal MediaSnapshot? Current { get; private set; }

    internal async Task StartAsync()
    {
        try
        {
            var manager = await GlobalSystemMediaTransportControlsSessionManager.RequestAsync();
            if (_disposed)
                return;
            _manager = manager;
            manager.CurrentSessionChanged += CurrentSessionChanged;
            Attach();
        }
        catch (Exception error) when (PlayerUnavailable(error))
        {
            System.Diagnostics.Debug.WriteLine($"Media sessions unavailable: {error.Message}");
        }
    }

    private void CurrentSessionChanged(GlobalSystemMediaTransportControlsSessionManager sender, CurrentSessionChangedEventArgs args)
        => dispatcher.TryEnqueue(Attach);

    private void Attach()
    {
        if (_disposed || _manager is null)
            return;
        try
        {
            var next = _manager.GetCurrentSession();
            if (ReferenceEquals(next, _session))
                return;
            Detach();
            _session = next;
            _track = null;
            Publish(null);
            if (next is null)
                return;
            next.MediaPropertiesChanged += PropertiesChanged;
            next.PlaybackInfoChanged += StateChanged;
            next.TimelinePropertiesChanged += StateChanged;
            _ = ReadTrackAsync(next);
        }
        catch (Exception error) when (PlayerUnavailable(error))
        {
            System.Diagnostics.Debug.WriteLine(error.Message);
        }
    }

    private void PropertiesChanged(GlobalSystemMediaTransportControlsSession sender, MediaPropertiesChangedEventArgs args)
        => dispatcher.TryEnqueue(() => { if (ReferenceEquals(sender, _session)) _ = ReadTrackAsync(sender); });

    private void StateChanged(GlobalSystemMediaTransportControlsSession sender, object args)
        => dispatcher.TryEnqueue(() => { if (ReferenceEquals(sender, _session)) ReadState(); });

    private async Task ReadTrackAsync(GlobalSystemMediaTransportControlsSession session)
    {
        int request = ++_metadataRequest;
        try
        {
            var properties = await session.TryGetMediaPropertiesAsync();
            if (_disposed || !ReferenceEquals(session, _session) || request != _metadataRequest)
                return;

            var title = properties.Title?.Trim();
            var artist = (string.IsNullOrWhiteSpace(properties.Artist) ? properties.AlbumArtist : properties.Artist)?.Trim() ?? "";
            if (string.IsNullOrWhiteSpace(title))
            {
                _track = null;
                Publish(null);
                return;
            }
            var next = new Track(title, artist, properties.AlbumTitle ?? "", properties.TrackNumber, properties.Thumbnail);
            if (_track is not { } old || (old.Title, old.Artist, old.Album, old.Number) != (next.Title, next.Artist, next.Album, next.Number))
                _trackId++;
            _track = next;
            ReadState();
        }
        catch (Exception error) when (PlayerUnavailable(error))
        {
            System.Diagnostics.Debug.WriteLine(error.Message);
        }
    }

    private void ReadState()
    {
        if (_disposed || _session is not { } session || _track is not { } track)
            return;
        try
        {
            var playback = session.GetPlaybackInfo();
            var controls = playback.Controls;
            var status = playback.PlaybackStatus;
            var timeline = session.GetTimelineProperties();
            Publish(new MediaSnapshot(_trackId, track.Title, track.Artist, session.SourceAppUserModelId ?? "", status,
                controls.IsPlayPauseToggleEnabled || (status == PlaybackStatus.Playing ? controls.IsPauseEnabled : controls.IsPlayEnabled),
                controls.IsNextEnabled, controls.IsPreviousEnabled,
                MediaTimeline.Create(timeline.StartTime, timeline.EndTime, timeline.Position, timeline.LastUpdatedTime,
                    status == PlaybackStatus.Playing ? playback.PlaybackRate ?? 1 : 0,
                    controls.IsPlaybackPositionEnabled, timeline.MinSeekTime, timeline.MaxSeekTime),
                track.Thumbnail));
        }
        catch (Exception error) when (PlayerUnavailable(error))
        {
            System.Diagnostics.Debug.WriteLine(error.Message);
        }
    }

    private void Publish(MediaSnapshot? snapshot)
    {
        if (snapshot == Current)
            return;
        Current = snapshot;
        Changed?.Invoke();
    }

    internal Task<bool> TogglePlayPauseAsync() => Try(session =>
    {
        var info = session.GetPlaybackInfo();
        if (info.Controls.IsPlayPauseToggleEnabled)
            return session.TryTogglePlayPauseAsync().AsTask();
        return info.PlaybackStatus == PlaybackStatus.Playing
            ? info.Controls.IsPauseEnabled ? session.TryPauseAsync().AsTask() : Task.FromResult(false)
            : info.Controls.IsPlayEnabled ? session.TryPlayAsync().AsTask() : Task.FromResult(false);
    });

    internal Task<bool> NextAsync() => Try(session => session.TrySkipNextAsync().AsTask());

    internal Task<bool> PreviousAsync() => Try(session => session.TrySkipPreviousAsync().AsTask());

    internal Task<bool> SeekAsync(long trackId, double seconds) =>
        Current is { Timeline: { } timeline } media && media.TrackId == trackId && timeline.SeekPosition(seconds) is { } position
            ? Try(session => session.TryChangePlaybackPositionAsync(position.Ticks).AsTask())
            : Task.FromResult(false);

    private async Task<bool> Try(Func<GlobalSystemMediaTransportControlsSession, Task<bool>> action)
    {
        if (_session is not { } session || _disposed)
            return false;
        try
        {
            return await action(session);
        }
        catch (Exception error) when (PlayerUnavailable(error))
        {
            return false;
        }
    }

    private static bool PlayerUnavailable(Exception error) =>
        error is COMException or InvalidOperationException or UnauthorizedAccessException;

    /// <summary>A friendly player name from its app id.</summary>
    internal static string DisplayName(string appId)
    {
        string name = Path.GetFileName(appId);
        if (name.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
            name = name[..^4];
        if (appId.Contains('!'))
        {
            string package = appId.Split('!')[0].Split('_')[0];
            name = package.Split('.').Last();
        }
        return string.IsNullOrWhiteSpace(name) ? "Media" : name;
    }

    /// <summary>Prefers the player's existing window, then uses its registered app id to activate a packaged player.</summary>
    internal static async Task<bool> OpenPlayerAsync(string appId)
    {
        if (string.IsNullOrWhiteSpace(appId))
            return false;
        try
        {
            var window = TaskWindows.List(new HashSet<nint>(), limit: 64).FirstOrDefault(task =>
                string.Equals(task.IconSource, $@"shell:AppsFolder\{appId}", StringComparison.OrdinalIgnoreCase)
                || string.Equals(Path.GetFileNameWithoutExtension(task.ProcessPath), Path.GetFileNameWithoutExtension(appId),
                    StringComparison.OrdinalIgnoreCase));
            if (window is not null && TaskWindows.Activate(window.Handle))
                return true;
            if (!appId.Contains('!'))
                return false;
            await GameLaunch.ActivateAppAsync(appId);
            return true;
        }
        catch (Exception error) when (error is System.ComponentModel.Win32Exception || PlayerUnavailable(error))
        {
            return false;
        }
    }

    private void Detach()
    {
        if (_session is not { } session)
            return;
        session.MediaPropertiesChanged -= PropertiesChanged;
        session.PlaybackInfoChanged -= StateChanged;
        session.TimelinePropertiesChanged -= StateChanged;
        _session = null;
    }

    public void Dispose()
    {
        _disposed = true;
        if (_manager is { } manager)
            manager.CurrentSessionChanged -= CurrentSessionChanged;
        Detach();
        _manager = null;
    }
}
