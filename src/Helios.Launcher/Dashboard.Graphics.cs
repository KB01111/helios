using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher;

/// <summary>
/// The dashboard's graphics: the cinematic backdrop, ambient light, tile effects, the tab pill, screen transitions,
/// the launch splash and the Graphics quality setting. The effects themselves live in the Graphics folder.
/// </summary>
public sealed partial class Dashboard
{
    private GraphicsEngine _graphics = null!;
    private CinematicBackdrop _backdrop = null!;
    private AmbientLight _ambient = null!;
    private TabIndicator _tabIndicator = null!;
    private readonly Dictionary<GraphicsQuality, Button> _qualityButtons = [];
    private string? _heroGameId;
    private int _ambientRequest;
    private int _launchGeneration;
    private DispatcherQueueTimer? _launchTimeout;
    private bool _powerClosing;

    private bool AnimationsEnabled => Motion.Enabled;
    private bool LaunchShowing => LaunchOverlay.Visibility == Visibility.Visible;

    /// <summary>Before InitializeComponent: the intro and the first frame already depend on the graphics profile.</summary>
    private void CreateGraphics() => _graphics = new GraphicsEngine(DispatcherQueue.GetForCurrentThread());

    private void InitializeGraphics()
    {
        _backdrop = new CinematicBackdrop(BackdropHost, _graphics);
        _ambient = new AmbientLight(AmbientHost, _graphics);
        _tabIndicator = new TabIndicator(TabIndicatorHost);
        TabsPanel.SizeChanged += (_, _) => MoveTabIndicator();
        _graphics.ProfileChanged += GraphicsProfileChanged;
        TileEffects.HoverIntent += TileHoverIntent;
        PowerCard.SizeChanged += (_, args) => PowerCard.CenterPoint = new Vector3((float)args.NewSize.Width / 2, (float)args.NewSize.Height / 2, 0);
        LaunchCard.SizeChanged += (_, args) => LaunchCard.CenterPoint = new Vector3((float)args.NewSize.Width / 2, (float)args.NewSize.Height / 2, 0);
        LaunchBackdrop.SizeChanged += (_, args) => LaunchBackdrop.CenterPoint = new Vector3((float)args.NewSize.Width / 2, (float)args.NewSize.Height / 2, 0);
        FavoriteGlyph.SizeChanged += (_, args) => FavoriteGlyph.CenterPoint = new Vector3((float)args.NewSize.Width / 2, (float)args.NewSize.Height / 2, 0);
        // Every status message eases in, so changes are noticed without being jarring.
        Status.RegisterPropertyChangedCallback(TextBlock.TextProperty, (_, _) => Motion.Enter(Status, new Vector3(0, 6, 0), 300, fromOpacity: .25f));
        BuildQualityRow();
        ApplyGlass();
    }

    private void GraphicsProfileChanged()
    {
        TileEffects.ApplyAll();
        ApplyGlass();
        UpdateBlur();
        RenderQuality();
    }

    // ---- Tiles ----

    private void TileLoaded(object sender, RoutedEventArgs args)
    {
        if (sender is Grid root)
            TileEffects.Attach(_graphics, root);
    }

    /// <summary>The template root is a Grid (shadow plus button); focus and invoke go to the button.</summary>
    private static Control? TileButton(UIElement? element) =>
        element is Panel { Children.Count: > 1 } panel ? panel.Children[1] as Control : element as Control;

    /// <summary>The pointer rested on a tile: feature it like keyboard focus would, without stealing focus.</summary>
    private void TileHoverIntent(Button tile)
    {
        if (tile.Tag is not GameEntry game || IntroShowing || PowerMenuOpen)
            return;
        if (_screen == Screen.Home && _featured?.Id != game.Id)
        {
            _featured = game;
            UpdateHero(game);
        }
        else if (_screen == Screen.Library)
        {
            QueueBackdrop(game);
        }
    }

    // ---- Screens ----

    private static int TabOrder(Screen screen) => screen switch
    {
        Screen.Home => 0,
        Screen.Library or Screen.Picker => 1,
        Screen.Settings => 2,
        _ => 3,
    };

    /// <summary>Direction-aware entrance: tabs slide the way you moved, details rise and zoom in, Back returns left.</summary>
    private void AnimateIn(UIElement pane, Screen from, Screen to)
    {
        if (!AnimationsEnabled)
            return;
        if (to == Screen.Details)
        {
            Motion.Enter(pane, new Vector3(0, 30, 0), 520, fromScale: .985f);
        }
        else
        {
            var offset = from == Screen.Details ? new Vector3(-36, 0, 0)
                : TabOrder(to) >= TabOrder(from) ? new Vector3(52, 0, 0) : new Vector3(-52, 0, 0);
            Motion.Enter(pane, offset, 480);
        }
        StaggerTiles(to, 70);
    }

    /// <summary>Shelves and grids settle in tile by tile.</summary>
    private void StaggerTiles(Screen screen, double startMs)
    {
        if (!AnimationsEnabled)
            return;
        if (screen == Screen.Home)
        {
            bool grid = _theme.Layout == HomeLayout.Grid;
            Motion.Stagger(Realized(Shelf), grid ? new Vector3(0, 26, 0) : new Vector3(40, 0, 0), stepMs: 36, startMs: startMs, fromScale: .94f);
            Motion.Stagger(Realized(AppsShelf), new Vector3(40, 0, 0), stepMs: 30, startMs: startMs + 80, limit: 10, fromScale: .94f);
            Motion.Stagger(Realized(Favorites), new Vector3(40, 0, 0), stepMs: 36, startMs: startMs + 120, fromScale: .94f);
        }
        else if (screen == Screen.Library)
        {
            Motion.Stagger(Realized(GameGrid), new Vector3(0, 26, 0), stepMs: 26, startMs: startMs, limit: 18, fromScale: .95f);
        }
    }

    private static IEnumerable<UIElement> Realized(ItemsRepeater repeater)
    {
        int count = Math.Min(repeater.ItemsSourceView?.Count ?? 0, 40);
        for (int index = 0; index < count; index++)
            if (repeater.TryGetElement(index) is { } element)
                yield return element;
    }

    private void MoveTabIndicator()
    {
        var target = _screen switch
        {
            Screen.Home => HomeTab,
            Screen.Settings => SettingsTab,
            Screen.Details => _returnScreen == Screen.Home ? HomeTab : LibraryTab,
            _ => LibraryTab,
        };
        if (target.ActualWidth <= 0)
            return;
        var position = target.TransformToVisual(TabsPanel).TransformPoint(new global::Windows.Foundation.Point(0, 0));
        _tabIndicator.MoveTo((float)position.X, (float)target.ActualWidth, (float)target.ActualHeight);
    }

    private void UpdateTabColors()
    {
        if (ThemeBrush("HeliosChip") is SolidColorBrush chip && ThemeBrush("HeliosAccent") is SolidColorBrush accent)
            _tabIndicator.SetColors(chip.Color, accent.Color);
    }

    /// <summary>The hero text glides in whenever a different game is featured.</summary>
    private void AnimateHero(GameEntry? game)
    {
        if (game?.Id == _heroGameId)
            return;
        _heroGameId = game?.Id;
        if (_screen == Screen.Home && !IntroShowing)
            Motion.Enter(HeroText, new Vector3(22, 0, 0), 460, fromOpacity: .3f);
    }

    // ---- Backdrop and ambient light ----

    private void UpdateBlur() =>
        _backdrop.SetBlur(_graphics.Profile.BlurFor(_screen == Screen.Home ? _theme.Layout : HomeLayout.Grid, _screen == Screen.Details));

    /// <summary>Washes the ambient light in the game's dominant color, or the accent for neutral art and solid themes.</summary>
    private async void UpdateAmbient(GameEntry? game)
    {
        int request = ++_ambientRequest;
        (byte R, byte G, byte B)? color = null;
        if (_theme.Backdrop == BackdropStyle.GameArt && game?.Artwork is { } artwork)
            color = await ArtworkColors.DominantAsync(artwork);
        if (request != _ambientRequest)
            return; // Focus moved on while the art was sampled.
        if (color is { } found)
            _ambient.SetColor(ArtworkPalette.Glow(found));
        else if (ConsoleTheme.TryParseColor(_theme.Accent, out var accent))
            _ambient.SetColor(accent);
    }

    private global::Windows.UI.Color AccentColor() =>
        ThemeBrush("HeliosAccent") is SolidColorBrush brush ? brush.Color : Microsoft.UI.ColorHelper.FromArgb(255, 255, 184, 107);

    /// <summary>Frosted glass on the power card at Balanced and Ultra, when Windows Transparency effects are on.</summary>
    private void ApplyGlass()
    {
        PowerCard.Background = _graphics.Profile.Glass
            ? new AcrylicBrush
            {
                TintColor = Microsoft.UI.ColorHelper.FromArgb(255, 21, 24, 32),
                TintOpacity = .62,
                TintLuminosityOpacity = .85,
                FallbackColor = Microsoft.UI.ColorHelper.FromArgb(0xF2, 21, 24, 32),
            }
            : ThemeBrush("HeliosPanel");
    }

    // ---- Power menu motion ----

    private void AnimatePowerCard(bool opening)
    {
        if (opening)
        {
            Motion.Enter(PowerOverlay, Vector3.Zero, 260);
            Motion.Enter(PowerCard, new Vector3(0, 28, 0), 480, fromScale: .93f);
        }
        Motion.Stagger(PowerChoices.Children, new Vector3(0, 12, 0), stepMs: 26, durationMs: 380, startMs: opening ? 60 : 0);
    }

    // ---- Launch splash ----

    private void ShowLaunch(GameEntry game)
    {
        _launchGeneration++;
        LaunchTitle.Text = game.Title;
        LaunchVerb.Text = game.IsApp ? "OPENING" : "STARTING";
        var art = Tile.LoadArtwork(game.Artwork, 1040);
        bool icon = game.Source is GameSource.Windows or GameSource.App;
        LaunchArt.Source = art;
        LaunchArt.Stretch = icon ? Stretch.Uniform : Stretch.UniformToFill;
        LaunchBackdrop.Source = icon ? null : art;
        LaunchHint.Text = _controllerInput ? "Press B to return to Helios" : "Press Esc to return to Helios";
        LaunchOverlay.Visibility = Visibility.Visible;
        Motion.Enter(LaunchOverlay, Vector3.Zero, 320);
        Motion.Enter(LaunchCard, new Vector3(0, 36, 0), 760, delayMs: 40, fromScale: .84f);
        Motion.Settle(LaunchBackdrop, 1.18f, 2600);
        Motion.Stagger(LaunchContent.Children.Skip(1), new Vector3(0, 14, 0), stepMs: 50, durationMs: 460, startMs: 160);
        if (_launchTimeout is null)
        {
            _launchTimeout = DispatcherQueue.CreateTimer();
            _launchTimeout.Interval = TimeSpan.FromSeconds(12);
            _launchTimeout.IsRepeating = false;
            _launchTimeout.Tick += (_, _) => HideLaunch(animate: true); // Some launchers never take the foreground.
        }
        _launchTimeout.Stop();
        _launchTimeout.Start();
    }

    private void HideLaunch(bool animate)
    {
        if (!LaunchShowing)
            return;
        _launchTimeout?.Stop();
        int generation = _launchGeneration;
        void Done()
        {
            if (generation != _launchGeneration)
                return; // Another launch started while this splash faded.
            LaunchOverlay.Visibility = Visibility.Collapsed;
            LaunchArt.Source = null;
            LaunchBackdrop.Source = null;
        }
        if (animate)
            Motion.Exit(LaunchOverlay, Vector3.Zero, 260, Done);
        else
            Done();
        if (animate)
            DispatcherQueue.TryEnqueue(RestoreFocus);
    }

    private void LaunchOverlayTapped(object sender, Microsoft.UI.Xaml.Input.TappedRoutedEventArgs args) => HideLaunch(animate: true);

    // ---- Settings: Graphics quality ----

    private void BuildQualityRow()
    {
        var style = (Style)Application.Current.Resources["HeliosPill"];
        foreach (var quality in GraphicsProfile.Levels)
        {
            var button = new Button { Content = GraphicsProfile.Label(quality), Style = style };
            button.Click += (_, _) => SetGraphicsQuality(quality, persist: true);
            _qualityButtons[quality] = button;
            QualityRow.Children.Add(button);
        }
        RenderQuality();
    }

    private void LoadGraphicsQuality(IReadOnlyDictionary<string, string> settings) =>
        SetGraphicsQuality(GraphicsProfile.Parse(settings.GetValueOrDefault(GraphicsProfile.SettingKey)), persist: false);

    private async void SetGraphicsQuality(GraphicsQuality quality, bool persist)
    {
        _graphics.SetQuality(quality);
        RenderQuality();
        if (persist && _store is { } store)
            await SaveSettingAsync(store, GraphicsProfile.SettingKey, quality.ToString(), "graphics setting");
    }

    private void RenderQuality()
    {
        foreach (var (quality, button) in _qualityButtons)
        {
            bool selected = quality == _graphics.Quality;
            StyleChip(button, selected);
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button,
                $"Graphics quality: {GraphicsProfile.Label(quality)}{(selected ? ", selected" : string.Empty)}");
        }
        var profile = _graphics.Profile;
        string message = GraphicsProfile.Describe(_graphics.Quality);
        if (!profile.Motion)
            message += " Animation effects are off in Windows, so Helios does not animate.";
        if (_graphics.Quality != GraphicsQuality.Performance && !profile.Blur)
            message += " Transparency effects are off in Windows, so blur and glass are skipped.";
        QualityMessage.Text = message;
    }
}
