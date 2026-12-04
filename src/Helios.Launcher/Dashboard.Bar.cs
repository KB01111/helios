using System.Numerics;
using Helios.Library;
using Helios.Plugin.Client;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Storage.Streams;

namespace Helios_Launcher;

/// <summary>
/// The Dynamic Bar's live activities and the Dynamic Island they expand into. Media comes from Windows media
/// sessions (events, no polling). Plugin widgets render only while Helios is in front and plugins are allowed, and
/// refresh no faster than each widget asks; nothing here runs while a game has the foreground.
/// </summary>
public sealed partial class Dashboard
{
    private MediaSessions? _media;
    private IRandomAccessStreamReference? _mediaArtSource;
    private bool _mediaDirty;
    private DispatcherQueueTimer? _pluginRefresh;
    private bool _refreshingWidgets;
    private readonly HashSet<string> _shownWidgets = [];

    private DispatcherQueueTimer? _mediaClock;
    private Button? _islandAnchor, _islandReturnFocus;
    private int _islandTransition, _islandWidgetRequest, _mediaPillTransition;
    private bool _islandWidgetsLoading, _mediaPillShown;

    private bool IslandOpen => _islandAnchor is not null;

    private void InitializeBar()
    {
        _pluginRefresh = DispatcherQueue.CreateTimer();
        _pluginRefresh.IsRepeating = false;
        _pluginRefresh.Tick += (_, _) => _ = RefreshPluginWidgetsAsync();
        _mediaClock = DispatcherQueue.CreateTimer();
        _mediaClock.Interval = TimeSpan.FromMilliseconds(250);
        _mediaClock.Tick += (_, _) => TickMediaClock();
        foreach (var view in new[] { IslandMedia, DesktopMedia })
        {
            view.CommandRequested += command => _ = MediaCommandAsync(command);
            view.SeekRequested += MediaSeekAsync;
        }
        if (Inspection.Enabled)
            return; // Headless inspection stays independent of whatever is playing on this PC.
        _media = new MediaSessions(DispatcherQueue);
        _media.Changed += () =>
        {
            if (_windowActive)
                RenderMedia();
            else
                _mediaDirty = true;
        };
        _ = _media.StartAsync();
        _window.Closed += (_, _) =>
        {
            _pluginRefresh.Stop();
            _mediaClock.Stop();
            _media.Dispose();
        };
    }

    /// <summary>Called when Helios comes back to the front.</summary>
    private void ResumeBar()
    {
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, MaybeShowWelcome);
        if (_mediaDirty)
        {
            _mediaDirty = false;
            RenderMedia();
        }
        UpdateMediaClock();
    }

    // ---- Bar style ----

    /// <summary>
    /// Settings &gt; Desktop &gt; Bar. Islands: each island carries its own glass. Rail: one flat, monochrome strip
    /// across the top, the islands sitting on it without glass of their own. Center clock: islands, with the time
    /// lifted out of the status island into one in the middle. Theme brushes are copied here, so a contrast change
    /// redraws it (through <see cref="RenderShellLayout"/>).
    /// </summary>
    private void ApplyBarStyle()
    {
        bool rail = _preferences.Bar == BarStyle.Rail;
        double gutter = _size.Width < 900 ? 16 : 40;
        Header.Padding = rail ? new Thickness(gutter, 6, gutter, 6)
            : _size.Width < 900 ? new Thickness(16, 10, 16, 6) : new Thickness(40, 14, 40, 6);
        Header.Margin = new Thickness(0, 0, 0, rail ? 8 : 0);
        if (rail)
        {
            Header.Background = ThemeBrush("HeliosIslandFill");
            Header.BorderBrush = ThemeBrush("HeliosChip");
            Header.BorderThickness = new Thickness(0, 0, 0, 1);
            foreach (var island in new[] { NavIsland, ActionsIsland, BarClockIsland })
            {
                island.Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent);
                island.BorderThickness = new Thickness(0);
            }
            foreach (var island in new[] { StatusButton, MediaPill, WidgetsPill })
            {
                island.Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent);
                island.BorderThickness = new Thickness(0);
            }
            // Monochrome: the brand mark gives up the accent, which stays for focus and selection.
            BrandDisc.Background = ThemeBrush("HeliosChip");
            BrandGlyph.Foreground = ThemeBrush("TextFillColorPrimaryBrush");
        }
        else
        {
            Header.ClearValue(Panel.BackgroundProperty);
            Header.ClearValue(Grid.BorderBrushProperty);
            Header.ClearValue(Grid.BorderThicknessProperty);
            foreach (var island in new[] { NavIsland, ActionsIsland, BarClockIsland })
            {
                island.ClearValue(Border.BackgroundProperty);
                island.ClearValue(Border.BorderThicknessProperty);
            }
            foreach (var island in new Control[] { StatusButton, MediaPill, WidgetsPill })
            {
                island.ClearValue(Control.BackgroundProperty);
                island.ClearValue(Control.BorderThicknessProperty);
            }
            BrandDisc.ClearValue(Border.BackgroundProperty);
            BrandGlyph.ClearValue(TextBlock.ForegroundProperty);
        }
        UpdateClockVisibility();
        if (BarClockIsland.Visibility == Visibility.Visible && BarClockTime.Text.Length == 0)
            UpdateClock(); // First time shown: fill it now rather than on the next clock tick.
        UpdateActivityRail();
    }

    private void UpdateActivityRail()
    {
        bool compact = _size.Width < (_shellHome ? 1340 : 1040);
        bool activities = MediaPill.Visibility == Visibility.Visible || WidgetsPill.Visibility == Visibility.Visible || PluginBar.Children.Count > 0;
        ActivityRail.Visibility = Visible(activities || BarClockIsland.Visibility == Visibility.Visible);
        Grid.SetRow(ActivityRail, compact ? 1 : 0);
        Grid.SetColumn(ActivityRail, compact ? 0 : 1);
        Grid.SetColumnSpan(ActivityRail, compact ? 3 : 1);
        ActivityRail.Margin = new Thickness(0, compact ? 6 : 0, 0, 0);
        MediaPillText.Width = compact ? 174 : 150;
    }

    // ---- Media ----

    private bool DesktopMediaVisible => DesktopShowing && DesktopMediaCard.Visibility == Visibility.Visible
        && (DesktopWidgetScroll.Visibility == Visibility.Visible || CompactWidgetsFlyout.IsOpen);

    private void RenderMedia()
    {
        var media = _media?.Current;
        bool show = media is not null;
        if (show != _mediaPillShown)
        {
            _mediaPillShown = show;
            int transition = ++_mediaPillTransition;
            MediaPill.IsEnabled = show;
            if (show)
            {
                MediaPill.Visibility = Visibility.Visible;
                if (AnimationsEnabled)
                    Motion.Enter(MediaPill, new Vector3(0, -4, 0), 210, fromOpacity: 0, fromScale: .96f);
                else
                    MediaPill.Opacity = 1;
            }
            else if (AnimationsEnabled && ActivityRail.Visibility == Visibility.Visible)
            {
                Motion.Exit(MediaPill, new Vector3(0, -4, 0), 140, () =>
                {
                    if (transition == _mediaPillTransition)
                    {
                        MediaPill.Visibility = Visibility.Collapsed;
                        UpdateActivityRail();
                    }
                });
            }
            else
            {
                MediaPill.Visibility = Visibility.Collapsed;
            }
        }

        if (media is not null)
        {
            MediaTitle.Text = media.Title;
            MediaArtist.Text = media.Artist;
            MediaArtist.Visibility = Visible(media.Artist.Length > 0);
            string description = $"{media.StatusLabel}: {media.Title}{(media.Artist.Length > 0 ? $" by {media.Artist}" : "")}";
            AutomationPropertiesHelper.SetName(MediaPill, $"{description}. Open media controls");
            ToolTipService.SetToolTip(MediaPill, description);
        }

        IslandMedia.Render(media);
        RenderDesktopMedia(media);
        RenderControlMedia(media);
        if (!ReferenceEquals(media?.Thumbnail, _mediaArtSource))
        {
            _mediaArtSource = media?.Thumbnail;
            SetMediaArt(null);
            if (_mediaArtSource is { } thumbnail)
                _ = LoadMediaArtAsync(thumbnail);
        }
        if (IslandOpen)
        {
            if (_islandAnchor == MediaPill && !show && WidgetsPill.Visibility == Visibility.Visible)
                _islandAnchor = _islandReturnFocus = WidgetsPill;
            if (_islandAnchor == MediaPill && !show)
                CloseIsland(animate: true);
            else
                RenderIslandContent();
        }
        UpdateActivityRail();
        UpdateMediaClock();
    }

    private async Task LoadMediaArtAsync(IRandomAccessStreamReference thumbnail)
    {
        try
        {
            using var stream = await thumbnail.OpenReadAsync();
            var bitmap = new BitmapImage { DecodePixelWidth = 216 };
            await bitmap.SetSourceAsync(stream);
            if (!_closed && ReferenceEquals(thumbnail, _mediaArtSource))
                SetMediaArt(bitmap);
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or IOException
            or UnauthorizedAccessException or ArgumentException or InvalidOperationException)
        {
            System.Diagnostics.Debug.WriteLine($"Media artwork unavailable: {error.Message}");
        }
    }

    private void SetMediaArt(BitmapImage? bitmap)
    {
        MediaArt.Source = ControlMediaArt.Source = bitmap;
        MediaPillFallback.Visibility = ControlMediaFallback.Visibility = Visible(bitmap is null);
        IslandMedia.SetArtwork(bitmap, AnimationsEnabled && IslandOpen);
        DesktopMedia.SetArtwork(bitmap, AnimationsEnabled && DesktopMediaVisible);
    }

    private void UpdateMediaClock()
    {
        if (_mediaClock is not { } timer)
            return;
        bool tick = _windowActive && !_closed && !_suspended && (IslandOpen || DesktopMediaVisible)
            && _media?.Current is { IsPlaying: true, Timeline: not null };
        if (tick && !timer.IsRunning)
            timer.Start();
        else if (!tick && timer.IsRunning)
            timer.Stop();
        TickMediaClock();
    }

    private void TickMediaClock()
    {
        var now = DateTimeOffset.UtcNow;
        if (IslandOpen)
            IslandMedia.UpdatePosition(now);
        if (DesktopMediaVisible)
            DesktopMedia.UpdatePosition(now);
    }

    private async Task MediaCommandAsync(MediaCommand command)
    {
        if (_media is not { Current: { } media } player)
            return;
        SetMediaError(null);
        bool success = command switch
        {
            MediaCommand.PlayPause => await player.TogglePlayPauseAsync(),
            MediaCommand.Previous => await player.PreviousAsync(),
            MediaCommand.Next => await player.NextAsync(),
            MediaCommand.Open => await MediaSessions.OpenPlayerAsync(media.SourceApp),
            _ => false,
        };
        if (!success && player.Current?.TrackId == media.TrackId)
            SetMediaError(command == MediaCommand.Open ? "Could not bring the player forward." : "The player did not accept that control.");
        else if (success && command == MediaCommand.Open)
            CloseIsland(animate: false);
    }

    private async Task<bool> MediaSeekAsync(long trackId, double position)
    {
        if (_media is not { Current.TrackId: var current } player || current != trackId)
            return false;
        SetMediaError(null);
        bool accepted = await player.SeekAsync(trackId, position);
        if (!accepted && player.Current?.TrackId == trackId)
            SetMediaError("The player did not accept the new position.");
        return accepted;
    }

    private void SetMediaError(string? error)
    {
        IslandMedia.ShowError(error);
        DesktopMedia.ShowError(error);
        if (error is not null)
            Status.Text = error;
    }

    private Task MediaToggleAsync() => MediaCommandAsync(MediaCommand.PlayPause);

    private async void MediaPlayPauseClicked(object sender, RoutedEventArgs args) => await MediaToggleAsync();

    // ---- Dynamic Island ----

    private void MediaPillClicked(object sender, RoutedEventArgs args)
    {
        if (sender is Button anchor && anchor.IsEnabled)
            OpenIsland(anchor);
    }

    private void OpenIsland(Button anchor)
    {
        if (IslandOpen)
        {
            CloseIsland(animate: true);
            return;
        }

        _islandTransition++;
        _islandAnchor = _islandReturnFocus = anchor;
        MediaPillGlyph.Glyph = anchor == MediaPill ? "\uE70E" : "\uE70D";
        IslandLayer.Visibility = Visibility.Visible;
        IslandLayer.IsHitTestVisible = true;
        IslandLayer.LayoutUpdated += IslandLayoutUpdated;
        _islandWidgetsLoading = WidgetsPill.Visibility == Visibility.Visible;
        IslandWidgets.Children.Clear();
        RenderIslandContent();
        PositionIsland();
        PlayMenuSound(MenuCue.Open);
        if (AnimationsEnabled)
            Motion.Enter(IslandCard, new Vector3(0, -8, 0), 240, fromOpacity: 0, fromScale: .94f);
        else
        {
            IslandCard.Opacity = 1;
            IslandCard.Translation = Vector3.Zero;
            IslandCard.Scale = Vector3.One;
        }
        if (anchor != MediaPill || !IslandMedia.FocusTransport())
            IslandClose.Focus(FocusState.Programmatic);
        UpdateMediaClock();
        _ = RenderIslandWidgetsAsync();
    }

    private void PositionIsland()
    {
        if (_islandAnchor is not { } anchor || IslandLayer.ActualWidth <= 0 || anchor.ActualWidth <= 0)
            return;
        var point = anchor.TransformToVisual(IslandLayer).TransformPoint(new global::Windows.Foundation.Point(anchor.ActualWidth / 2, anchor.ActualHeight));
        const double inset = 12;
        double width = Math.Clamp(IslandLayer.ActualWidth - inset * 2, 0, 400);
        double x = Math.Clamp(point.X - width / 2, inset, Math.Max(inset, IslandLayer.ActualWidth - inset - width));
        double y = point.Y + 7;
        IslandCard.Width = width;
        IslandCard.MaxHeight = Math.Max(0, IslandLayer.ActualHeight - y - inset);
        IslandCard.Margin = new Thickness(x, y, 0, 0);
        IslandCard.CenterPoint = new Vector3((float)(point.X - x), 0, 0);
    }

    private void IslandLayoutUpdated(object? sender, object args) => PositionIsland();

    private void CloseIsland(bool animate)
    {
        if (!IslandOpen)
        {
            if (!animate && IslandLayer.Visibility == Visibility.Visible)
            {
                _islandTransition++;
                IslandLayer.Visibility = Visibility.Collapsed;
            }
            return;
        }

        _islandAnchor = null;
        MediaPillGlyph.Glyph = "\uE70D";
        int transition = ++_islandTransition;
        _islandWidgetRequest++;
        IslandLayer.LayoutUpdated -= IslandLayoutUpdated;
        IslandLayer.IsHitTestVisible = false;
        IslandMedia.CancelSeek();
        UpdateMediaClock();

        if (_windowActive)
        {
            var target = _islandReturnFocus;
            if (target is not { IsEnabled: true, Visibility: Visibility.Visible } || !target.Focus(FocusState.Programmatic))
                RestoreFocus();
        }
        _islandReturnFocus = null;

        if (animate && AnimationsEnabled)
        {
            Motion.Exit(IslandCard, new Vector3(0, -6, 0), 150, () =>
            {
                if (transition == _islandTransition)
                    IslandLayer.Visibility = Visibility.Collapsed;
            });
        }
        else
        {
            IslandLayer.Visibility = Visibility.Collapsed;
        }
    }

    private void IslandLayerTapped(object sender, TappedRoutedEventArgs args) => CloseIsland(animate: true);

    private void IslandCardTapped(object sender, TappedRoutedEventArgs args) => args.Handled = true;

    private void IslandCloseClicked(object sender, RoutedEventArgs args) => CloseIsland(animate: true);

    private void RenderIslandContent()
    {
        bool media = _media?.Current is not null;
        bool widgets = IslandWidgets.Children.Count > 0;
        bool focusedMedia = !media && IsInside(FocusManager.GetFocusedElement(XamlRoot) as DependencyObject, IslandMedia);
        MediaPillGlyph.Glyph = _islandAnchor == MediaPill ? "\uE70E" : "\uE70D";
        IslandHeading.Text = widgets || _islandAnchor == WidgetsPill ? "Live activities" : "Now playing";
        IslandMedia.Visibility = Visible(media);
        IslandWidgets.Visibility = Visible(widgets);
        IslandWidgetDivider.Visibility = Visible(media && widgets);
        IslandEmpty.Text = _islandWidgetsLoading ? "Loading activities…" : "No active widgets.";
        IslandEmpty.Visibility = Visible(!media && !widgets);
        if (focusedMedia)
            IslandClose.Focus(FocusState.Programmatic);
    }

    private async Task RenderIslandWidgetsAsync()
    {
        int request = ++_islandWidgetRequest;
        var views = new List<FrameworkElement>();
        if (CoreRunning && _lifecycle.Policy.AllowPlugins && _core is { } core)
        {
            foreach (var plugin in _pluginList.Where(p => p.State is PluginState.Ready or PluginState.Running && p.Surfaces.Contains("island")))
            {
                try
                {
                    if (await core.RenderAsync(plugin.Id, "island") is { } widget)
                    {
                        string id = plugin.Id;
                        views.Add(WidgetView.Build(widget, compact: false, action => _ = InvokePluginAsync(id, action)));
                    }
                }
                catch (Exception error) when (error is CoreException or CoreUnavailableException or OperationCanceledException)
                {
                    System.Diagnostics.Debug.WriteLine(error.Message);
                }
                if (!IslandOpen || request != _islandWidgetRequest)
                    return;
            }
        }
        if (!IslandOpen || request != _islandWidgetRequest)
            return;
        _islandWidgetsLoading = false;
        // An update must not remove the control a keyboard or controller is about to activate.
        if (!IsInside(FocusManager.GetFocusedElement(XamlRoot) as DependencyObject, IslandWidgets))
        {
            bool firstWidgets = IslandWidgets.Children.Count == 0;
            IslandWidgets.Children.Clear();
            foreach (var view in views)
                IslandWidgets.Children.Add(view);
            if (firstWidgets && AnimationsEnabled)
                Motion.Stagger(views, new Vector3(0, 5, 0), stepMs: 16, durationMs: 180, limit: 3, fromOpacity: .5f);
        }
        RenderIslandContent();
    }

    // ---- Plugin widgets in the bar and on the workspace ----

    private IReadOnlyList<PluginInfo> _pluginList = [];

    private async Task<IEnumerable<string>> PluginsFor(string surface)
    {
        if (_core is not { } core)
            return [];
        try
        {
            _pluginList = await core.ListPluginsAsync();
        }
        catch (Exception error) when (error is CoreException or CoreUnavailableException)
        {
            return [];
        }
        return _pluginList.Where(plugin => plugin.State is PluginState.Ready or PluginState.Running && plugin.Surfaces.Contains(surface))
            .Select(plugin => plugin.Id);
    }

    /// <summary>
    /// Renders plugin widgets for the bar and the workspace. Only runs while Helios Core is already running (or the
    /// caller asks to start it), Helios is in front, and the session policy allows plugins.
    /// </summary>
    private async Task RefreshPluginWidgetsAsync(bool startCore = false)
    {
        _pluginRefresh?.Stop();
        if (_refreshingWidgets || _core is not { } core || (!CoreRunning && !startCore) || !_windowActive || !_lifecycle.Policy.AllowPlugins)
            return;
        _refreshingWidgets = true;
        try
        {
            uint? soonest = null;
            var bar = new List<FrameworkElement>();
            var workspace = new List<FrameworkElement>();
            foreach (var plugin in await PluginsFor("dynamic_bar"))
            {
                if (await core.RenderAsync(plugin, "dynamic_bar") is not { } widget)
                    continue;
                var view = WidgetView.Build(widget, compact: true, action => _ = InvokePluginAsync(plugin, action));
                view.Tag = plugin;
                bar.Add(view);
                soonest = Min(soonest, widget.RefreshAfterMs);
            }
            bool showWorkspace = EffectiveHome == HomeFocus.Work && _screen == Screen.Home && ActiveWorkspace is { } active
                && active.Items.Any(item => PaletteIds.TryParsePlugin(item.Target, out _, out _));
            if (showWorkspace)
            {
                var wanted = ActiveWorkspace!.Items.Select(item => PaletteIds.TryParsePlugin(item.Target, out string id, out _) ? id : null)
                    .OfType<string>().ToHashSet();
                foreach (var plugin in (await PluginsFor("workspace")).Where(wanted.Contains))
                {
                    if (await core.RenderAsync(plugin, "workspace") is not { } widget)
                        continue;
                    workspace.Add(WidgetView.Build(widget, compact: false, action => _ = InvokePluginAsync(plugin, action)));
                    soonest = Min(soonest, widget.RefreshAfterMs);
                }
            }
            Replace(PluginBar, bar);
            WidgetsPill.Visibility = Visible(_pluginList.Any(p => p.State is PluginState.Ready or PluginState.Running && p.Surfaces.Contains("island")));
            UpdateActivityRail();
            // The desktop's widget column holds them windowed; the full-screen shell shows them under Workspaces.
            Panel host = _shellHome ? ShellWorkspaceWidgets : WorkspaceWidgets, other = _shellHome ? WorkspaceWidgets : ShellWorkspaceWidgets;
            Replace(other, []);
            other.Visibility = Visibility.Collapsed;
            Replace(host, workspace);
            host.Visibility = Visible(workspace.Count > 0);
            if (_islandAnchor == WidgetsPill && WidgetsPill.Visibility == Visibility.Collapsed)
            {
                if (_mediaPillShown)
                    _islandAnchor = _islandReturnFocus = MediaPill;
                else
                    CloseIsland(animate: true);
            }
            if (IslandOpen)
                _ = RenderIslandWidgetsAsync();
            // Ask again only as often as a visible widget wants, and never while Helios is hidden.
            if (soonest is { } refresh && _pluginRefresh is { } timer)
            {
                timer.Interval = TimeSpan.FromMilliseconds(refresh);
                timer.Start();
            }
        }
        catch (Exception error) when (error is CoreException or CoreUnavailableException or OperationCanceledException)
        {
            Replace(PluginBar, []);
            WidgetsPill.Visibility = Visibility.Collapsed;
            UpdateActivityRail();
            System.Diagnostics.Debug.WriteLine($"Plugin widgets unavailable: {error.Message}");
        }
        finally
        {
            _refreshingWidgets = false;
        }

        static uint? Min(uint? current, uint? next) => next is null ? current : current is null ? next : Math.Min(current.Value, next.Value);
    }

    /// <summary>Swaps widget views. New widgets spring in; widgets that were already showing update in place.</summary>
    private void Replace(Panel host, IReadOnlyList<FrameworkElement> views)
    {
        host.Children.Clear();
        foreach (var view in views)
        {
            host.Children.Add(view);
            string key = $"{host.Name}:{view.Tag}";
            if (_shownWidgets.Add(key) && AnimationsEnabled)
                WidgetView.Reveal(view, firstTime: true);
        }
        var present = views.Select(view => $"{host.Name}:{view.Tag}").ToHashSet();
        _shownWidgets.RemoveWhere(key => key.StartsWith(host.Name + ":", StringComparison.Ordinal) && !present.Contains(key));
    }

    private void StopPluginRefresh()
    {
        _pluginRefresh?.Stop();
    }
}
