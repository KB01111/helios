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

    private bool IslandOpen => IslandLayer.Visibility == Visibility.Visible && !_islandClosing;
    private bool _islandClosing;

    private void InitializeBar()
    {
        _pluginRefresh = DispatcherQueue.CreateTimer();
        _pluginRefresh.IsRepeating = false;
        _pluginRefresh.Tick += (_, _) => _ = RefreshPluginWidgetsAsync();
        IslandCard.SizeChanged += (_, args) => IslandCard.CenterPoint = new Vector3((float)args.NewSize.Width - 40, 0, 0);
        if (Inspection.Enabled)
            return; // Headless inspection stays independent of whatever is playing on this PC.
        _media = new MediaSessions();
        _media.Changed += () => DispatcherQueue.TryEnqueue(() =>
        {
            if (_windowActive)
                RenderMedia();
            else
                _mediaDirty = true; // Catch up when Helios comes back, not while a game runs.
        });
        _ = _media.StartAsync();
        _window.Closed += (_, _) =>
        {
            _pluginRefresh.Stop();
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
            foreach (var island in new[] { StatusButton, MediaPill })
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
            foreach (var island in new Control[] { StatusButton, MediaPill })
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
    }

    // ---- Media ----

    private void RenderMedia()
    {
        var media = _media?.Current;
        bool show = media is not null;
        if (show != (MediaPill.Visibility == Visibility.Visible))
        {
            if (show)
            {
                MediaPill.Visibility = Visibility.Visible;
                if (AnimationsEnabled)
                    Motion.Enter(MediaPill, new Vector3(12, 0, 0), 360, fromOpacity: 0, fromScale: .9f);
            }
            else if (AnimationsEnabled)
            {
                Motion.Exit(MediaPill, new Vector3(12, 0, 0), 200, () =>
                {
                    bool playing = _media?.Current is not null;
                    MediaPill.Visibility = Visible(playing);
                    if (playing)
                        Motion.Enter(MediaPill, new Vector3(12, 0, 0), 360, fromOpacity: 0, fromScale: .9f);
                });
            }
            else
            {
                MediaPill.Visibility = Visibility.Collapsed;
            }
        }
        RenderDesktopMedia(media);
        var thumbnail = media?.Thumbnail;
        if (!ReferenceEquals(thumbnail, _mediaArtSource))
        {
            _mediaArtSource = thumbnail;
            _ = LoadMediaArtAsync(thumbnail);
        }
        if (media is null)
        {
            IslandMedia.Visibility = Visibility.Collapsed;
            return;
        }
        MediaTitle.Text = media.Title;
        MediaArtist.Text = media.Artist;
        MediaPillGlyph.Glyph = media.IsPlaying ? "" : "";
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(MediaPill,
            $"{(media.IsPlaying ? "Playing" : "Paused")}: {media.Title}{(media.Artist.Length > 0 ? " by " + media.Artist : string.Empty)}. Open media controls");
        IslandSource.Text = MediaSessions.DisplayName(media.SourceApp).ToUpperInvariant();
        IslandTitle.Text = media.Title;
        IslandArtist.Text = media.Artist;
        IslandProgress.Visibility = Visible(media.Progress is not null);
        IslandProgress.Value = media.Progress ?? 0;
        MediaPlayGlyph.Glyph = media.IsPlaying ? "" : "";
        MediaPlayPause.IsEnabled = media.CanPlayPause;
        MediaNext.IsEnabled = media.CanNext;
        MediaPrevious.IsEnabled = media.CanPrevious;
        IslandMedia.Visibility = Visibility.Visible;
    }

    private async Task LoadMediaArtAsync(IRandomAccessStreamReference? thumbnail)
    {
        if (thumbnail is null)
        {
            MediaArt.Source = IslandArt.Source = DesktopMediaArt.Source = ControlMediaArt.Source = null;
            DesktopMediaWash.Background = null;
            return;
        }
        try
        {
            using var stream = await thumbnail.OpenReadAsync();
            var bitmap = new BitmapImage { DecodePixelWidth = 144 };
            await bitmap.SetSourceAsync(stream);
            if (!ReferenceEquals(thumbnail, _mediaArtSource))
                return; // The track changed while this loaded.
            MediaArt.Source = IslandArt.Source = DesktopMediaArt.Source = ControlMediaArt.Source = bitmap;
            // The cover washes the whole Now playing card; the scrim above it keeps the text readable.
            DesktopMediaWash.Background = _highContrast ? null
                : new Microsoft.UI.Xaml.Media.ImageBrush { ImageSource = bitmap, Stretch = Microsoft.UI.Xaml.Media.Stretch.UniformToFill };
            if (AnimationsEnabled)
            {
                Motion.Fade(IslandArt, 1, 240);
                DesktopMediaWash.Opacity = 0;
                Motion.Fade(DesktopMediaWash, .55f, 520);
            }
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or IOException or UnauthorizedAccessException)
        {
            if (!ReferenceEquals(thumbnail, _mediaArtSource))
                return;
            MediaArt.Source = IslandArt.Source = DesktopMediaArt.Source = ControlMediaArt.Source = null;
            DesktopMediaWash.Background = null;
        }
    }

    private async Task MediaToggleAsync()
    {
        if (_media is { } media && !await media.TogglePlayPauseAsync())
            Status.Text = "The player did not accept play or pause.";
    }

    private void MediaPillClicked(object sender, RoutedEventArgs args) => OpenIsland();

    private async void MediaPlayPauseClicked(object sender, RoutedEventArgs args) => await MediaToggleAsync();

    private async void MediaNextClicked(object sender, RoutedEventArgs args)
    {
        if (_media is { } media)
            await media.NextAsync();
    }

    private async void MediaPreviousClicked(object sender, RoutedEventArgs args)
    {
        if (_media is { } media)
            await media.PreviousAsync();
    }

    private void MediaOpenAppClicked(object sender, RoutedEventArgs args)
    {
        CloseIsland(animate: false);
        if (_media?.Current is not { } media || !MediaSessions.OpenPlayer(media.SourceApp))
            Status.Text = "Could not bring the player forward.";
    }

    // ---- Dynamic Island ----

    private void OpenIsland()
    {
        if (IslandOpen)
        {
            CloseIsland(animate: true);
            return;
        }
        RenderMedia();
        _islandClosing = false; // Reopened while it slid away: the pending close must not hide it.
        IslandLayer.Visibility = Visibility.Visible;
        PlayMenuSound(MenuCue.Open);
        // The island grows out of the bar, from its top-right corner, on a spring.
        if (AnimationsEnabled)
        {
            Motion.Enter(IslandCard, new Vector3(0, -18, 0), 360, fromOpacity: 0, fromScale: .86f);
            Motion.Stagger(((Panel)IslandCard.Child).Children, new Vector3(0, 8, 0), stepMs: 30, durationMs: 320, startMs: 60, limit: 6);
        }
        (MediaPlayPause.IsEnabled ? MediaPlayPause : (Control)MediaOpenApp).Focus(FocusState.Programmatic);
        _ = RenderIslandWidgetsAsync();
    }

    private void CloseIsland(bool animate)
    {
        if (IslandLayer.Visibility != Visibility.Visible || (animate && _islandClosing))
            return;
        if (animate && AnimationsEnabled)
        {
            _islandClosing = true;
            Motion.Exit(IslandCard, new Vector3(0, -12, 0), 180, () =>
            {
                if (!_islandClosing)
                    return;
                _islandClosing = false;
                IslandLayer.Visibility = Visibility.Collapsed;
            });
        }
        else
        {
            _islandClosing = false;
            IslandLayer.Visibility = Visibility.Collapsed;
        }
        if (MediaPill.Visibility == Visibility.Visible)
            MediaPill.Focus(FocusState.Programmatic);
    }

    private void IslandLayerTapped(object sender, TappedRoutedEventArgs args) => CloseIsland(animate: true);

    private void IslandCardTapped(object sender, TappedRoutedEventArgs args) => args.Handled = true;

    private async Task RenderIslandWidgetsAsync()
    {
        IslandWidgets.Children.Clear();
        if (!CoreRunning || !_lifecycle.Policy.AllowPlugins || _core is not { } core)
            return;
        foreach (var plugin in await PluginsFor("island"))
        {
            try
            {
                if (await core.RenderAsync(plugin, "island") is { } widget && IslandOpen)
                    IslandWidgets.Children.Add(WidgetView.Build(widget, compact: false, action => _ = InvokePluginAsync(plugin, action)));
            }
            catch (Exception error) when (error is CoreException or CoreUnavailableException)
            {
                System.Diagnostics.Debug.WriteLine(error.Message);
            }
        }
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
            // The desktop's widget column holds them, in the shell (whose Work view is that desktop) and in a window.
            Panel host = WorkspaceWidgets, other = ShellWorkspaceWidgets;
            Replace(other, []);
            other.Visibility = Visibility.Collapsed;
            Replace(host, workspace);
            host.Visibility = Visible(workspace.Count > 0);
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
