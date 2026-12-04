using System.Numerics;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher;

internal enum MediaCommand { PlayPause, Previous, Next, Open }

public sealed partial class MediaPlayerView : UserControl
{
    private readonly DispatcherQueueTimer _seekTimer;
    private MediaSnapshot? _media;
    private bool _updatingPosition;
    private bool _scrubbing;
    private double? _pendingPosition;
    private int _seekVersion;

    internal event Action<MediaCommand>? CommandRequested;
    internal event Func<long, double, Task<bool>>? SeekRequested;

    public MediaPlayerView()
    {
        InitializeComponent();
        _seekTimer = DispatcherQueue.CreateTimer();
        _seekTimer.Interval = TimeSpan.FromMilliseconds(180);
        _seekTimer.IsRepeating = false;
        _seekTimer.Tick += CommitSeek;
        PositionSlider.AddHandler(PointerPressedEvent, new PointerEventHandler(BeginScrub), true);
        PositionSlider.AddHandler(PointerReleasedEvent, new PointerEventHandler(EndScrub), true);
        PositionSlider.AddHandler(PointerCaptureLostEvent, new PointerEventHandler(EndScrub), true);
        PositionSlider.AddHandler(PointerCanceledEvent, new PointerEventHandler(CancelScrub), true);
        Unloaded += (_, _) => CancelSeek();
    }

    internal void Render(MediaSnapshot? media)
    {
        if (_media?.TrackId != media?.TrackId)
        {
            CancelSeek();
            ShowError(null);
        }
        _media = media;
        if (media is null)
            return;

        SourceLine.Text = $"{media.StatusLabel} · {MediaSessions.DisplayName(media.SourceApp)}";
        TrackTitle.Text = media.Title;
        Artist.Text = media.Artist;
        Artist.Visibility = media.Artist.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        ToolTipService.SetToolTip(TrackTitle, media.Title);
        ToolTipService.SetToolTip(Artist, media.Artist.Length == 0 ? null : media.Artist);

        PlayPause.IsEnabled = media.CanPlayPause;
        PlayGlyph.Glyph = media.IsPlaying ? "\uE769" : "\uE768";
        string playAction = media.IsPlaying ? "Pause" : "Play";
        AutomationPropertiesHelper.SetName(PlayPause, playAction);
        ToolTipService.SetToolTip(PlayPause, playAction);
        Previous.IsEnabled = media.CanPrevious;
        Next.IsEnabled = media.CanNext;
        OpenPlayer.IsEnabled = media.SourceApp.Length > 0;
        if (media.Timeline?.CanSeek != true)
            CancelSeek();
        UpdatePosition(DateTimeOffset.UtcNow);
    }

    internal void SetArtwork(ImageSource? image, bool animate)
    {
        Artwork.Source = image;
        ArtworkFallback.Visibility = Visibility.Visible;
        if (image is not null && animate)
        {
            Motion.Enter(Artwork, Vector3.Zero, 200);
            Motion.After(200, () =>
            {
                if (ReferenceEquals(Artwork.Source, image))
                    ArtworkFallback.Visibility = Visibility.Collapsed;
            });
        }
        else
        {
            ArtworkFallback.Visibility = image is null ? Visibility.Visible : Visibility.Collapsed;
            Artwork.Opacity = 1;
        }
    }

    internal bool FocusTransport() => PlayPause.IsEnabled && PlayPause.Focus(FocusState.Programmatic)
        || OpenPlayer.IsEnabled && OpenPlayer.Focus(FocusState.Programmatic)
        || Previous.IsEnabled && Previous.Focus(FocusState.Programmatic)
        || Next.IsEnabled && Next.Focus(FocusState.Programmatic);

    internal void ShowError(string? error)
    {
        ErrorText.Text = error ?? "";
        ErrorText.Visibility = error is null ? Visibility.Collapsed : Visibility.Visible;
    }

    internal void UpdatePosition(DateTimeOffset now)
    {
        if (_media?.Timeline is not { } timeline)
        {
            TimelinePanel.Visibility = Visibility.Collapsed;
            return;
        }

        TimelinePanel.Visibility = Visibility.Visible;
        PositionSlider.Visibility = timeline.CanSeek ? Visibility.Visible : Visibility.Collapsed;
        PositionProgress.Visibility = timeline.CanSeek ? Visibility.Collapsed : Visibility.Visible;
        double elapsed = Math.Clamp(_pendingPosition ?? timeline.Elapsed(now), 0, timeline.Duration);
        _updatingPosition = true;
        PositionProgress.Maximum = timeline.Duration;
        if (timeline.CanSeek)
        {
            if (PositionSlider.Minimum != timeline.SeekStart || PositionSlider.Maximum != timeline.SeekEnd)
            {
                PositionSlider.Minimum = 0;
                PositionSlider.Maximum = timeline.SeekEnd;
                PositionSlider.Minimum = timeline.SeekStart;
            }
            if (!_scrubbing && _pendingPosition is null)
                PositionSlider.Value = Math.Clamp(elapsed, timeline.SeekStart, timeline.SeekEnd);
        }
        PositionProgress.Value = elapsed;
        _updatingPosition = false;
        ElapsedText.Text = TimeLabel(elapsed);
        DurationText.Text = TimeLabel(timeline.Duration);
    }

    private static string TimeLabel(double seconds)
    {
        long total = (long)seconds;
        return total >= 3600 ? $"{total / 3600}:{total / 60 % 60:00}:{total % 60:00}" : $"{total / 60}:{total % 60:00}";
    }

    private void PositionChanged(object sender, RangeBaseValueChangedEventArgs args)
    {
        if (_updatingPosition || _media?.Timeline?.CanSeek != true)
            return;
        _seekVersion++;
        _pendingPosition = args.NewValue;
        ElapsedText.Text = TimeLabel(args.NewValue);
        _seekTimer.Stop();
        if (!_scrubbing)
            _seekTimer.Start();
    }

    private void BeginScrub(object sender, PointerRoutedEventArgs args)
    {
        if (!args.GetCurrentPoint(PositionSlider).Properties.IsLeftButtonPressed)
            return;
        _scrubbing = true;
        _seekTimer.Stop();
    }

    private void EndScrub(object sender, PointerRoutedEventArgs args)
    {
        _scrubbing = false;
        if (_pendingPosition is not null && !_seekTimer.IsRunning)
            _seekTimer.Start();
    }

    private void CancelScrub(object sender, PointerRoutedEventArgs args)
    {
        CancelSeek();
        UpdatePosition(DateTimeOffset.UtcNow);
    }

    internal void CancelSeek()
    {
        _seekTimer.Stop();
        _pendingPosition = null;
        _scrubbing = false;
        _seekVersion++;
    }

    private async void CommitSeek(DispatcherQueueTimer sender, object args)
    {
        if (_pendingPosition is not { } position || _media is not { } media || SeekRequested is not { } seek)
            return;
        int version = ++_seekVersion;
        if (await seek(media.TrackId, position) && media.Timeline == _media?.Timeline)
            await Task.Delay(350); // Give the player time to publish its new timeline.
        if (version != _seekVersion || _seekTimer.IsRunning || _scrubbing)
            return;
        _pendingPosition = null;
        UpdatePosition(DateTimeOffset.UtcNow);
    }

    private void PlayPauseClicked(object sender, RoutedEventArgs args) => CommandRequested?.Invoke(MediaCommand.PlayPause);
    private void PreviousClicked(object sender, RoutedEventArgs args) => CommandRequested?.Invoke(MediaCommand.Previous);
    private void NextClicked(object sender, RoutedEventArgs args) => CommandRequested?.Invoke(MediaCommand.Next);
    private void OpenClicked(object sender, RoutedEventArgs args) => CommandRequested?.Invoke(MediaCommand.Open);
}
