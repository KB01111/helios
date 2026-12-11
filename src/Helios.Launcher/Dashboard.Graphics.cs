using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher;

/// <summary>
/// The dashboard's graphics: the cinematic backdrop, ambient light, the particle field, tile effects, the tab pill,
/// screen transitions, the launch splash and the Graphics quality setting. The effects live in the Graphics folder.
/// </summary>
public sealed partial class Dashboard
{
    private GraphicsEngine _graphics = null!;
    private CinematicBackdrop _backdrop = null!;
    private AmbientLight _ambient = null!;
    private ParticleField _particles = null!;
    private FrameRateMeter _frameRate = null!;
    private HdrBlackLevel _hdrBlackLevel = null!;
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
        _particles = new ParticleField(ParticleHost, _graphics);
        _frameRate = new FrameRateMeter(FrameRateChip, FrameRateText);
        _hdrBlackLevel = HdrBlackLevel.OverOpaqueWindow(HdrHost, _graphics.Compositor, _window.AppWindow.Id);
        _hdrBlackLevel.Enabled = _preferences.HdrBlackLevel;
        _hdrBlackLevel.HdrChanged += RenderHdr;
        if (Inspection.Enabled)
            _frameRate.Start(); // Headless inspection records the frame rate to frames.txt.
        // Focused tiles stop breathing while a game has the foreground, and resume when Helios returns.
        _graphics.SuspendedChanged += TileEffects.ApplyAll;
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
        InitializeTransitions();
    }

    private void GraphicsProfileChanged()
    {
        TileEffects.ApplyAll();
        ApplyGlass();
        UpdateBlur();
        RenderQuality();
        RenderPreferences();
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
        if (_screen == Screen.Home && !_shellHome && _featured?.Id != game.Id)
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

    /// <summary>
    /// The screen entrance, per Settings > Motion > Screen transitions. Zoom (the default) lets screens rise out of the
    /// background with a little depth, the way a console home does; opening a game pushes in, going back pulls out.
    /// Slide moves the way you navigated, and Fade is a plain crossfade.
    /// </summary>
    private void AnimateIn(FrameworkElement pane, Screen from, Screen to)
    {
        if (!AnimationsEnabled)
            return;
        if (ReferenceEquals(pane, DesktopArea))
        {
            // The desktop container's Opacity, Scale and CenterPoint belong to RecedeDesktop's implicit transitions;
            // animating it here would fight them and leave it receding around the wrong point. Move its contents.
            AnimateDesktopEntrance(from);
            StaggerTiles(to, 70);
            return;
        }
        bool forward = TabOrder(to) >= TabOrder(from);
        switch (_preferences.Transition)
        {
            case TransitionStyle.Fade:
                Motion.Enter(pane, Vector3.Zero, 360);
                break;
            case TransitionStyle.Slide:
                if (to == Screen.Details)
                    Motion.Enter(pane, new Vector3(0, 30, 0), 520, fromScale: .985f);
                else
                    Motion.Enter(pane, from == Screen.Details ? new Vector3(-36, 0, 0) : new Vector3(forward ? 52 : -52, 0, 0), 480);
                break;
            default:
                // Scale around the top of the visible area so the content near the eye moves least.
                pane.CenterPoint = new Vector3((float)Math.Max(Body.ActualWidth, 1) / 2 - 40, (float)Math.Min(_size.Height * .3, 320), 0);
                float depth = to == Screen.Details ? .94f : from == Screen.Details ? 1.04f : forward ? .965f : 1.03f;
                Motion.Enter(pane, new Vector3(0, to == Screen.Details ? 18 : 0, 0), 560, fromScale: depth);
                // The backdrop answers with a small push of its own.
                if (to == Screen.Details || from == Screen.Details)
                    Motion.Settle(BackdropHost, to == Screen.Details ? 1.035f : .985f, 900);
                break;
        }
        StaggerTiles(to, 70);
    }

    /// <summary>Shelves and grids settle in tile by tile.</summary>
    private void StaggerTiles(Screen screen, double startMs)
    {
        if (!AnimationsEnabled)
            return;
        if (screen == Screen.Home && DesktopHome)
        {
            StaggerDesktop(startMs);
        }
        else if (screen == Screen.Home)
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
            Screen.Home => SelectedHomeTab,
            Screen.Settings => SettingsTab,
            Screen.Details => _returnScreen == Screen.Home ? SelectedHomeTab : LibraryTab,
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
        UpdateSettingsColors();
    }

    /// <summary>
    /// The hero text glides in line by line whenever a different game is featured: the source label leads, the title
    /// follows, then the details and buttons, like a console's game card.
    /// </summary>
    private void AnimateHero(GameEntry? game)
    {
        if (game?.Id == _heroGameId)
            return;
        _heroGameId = game?.Id;
        if (_screen != Screen.Home || IntroShowing || !AnimationsEnabled)
            return;
        HeroText.Opacity = 1;
        Motion.Stagger(HeroText.Children, new Vector3(28, 0, 0), stepMs: 38, durationMs: 520, fromOpacity: .1f);
    }

    /// <summary>
    /// Console-style shelves: the selected tile stays at the start of the row and the shelf slides beneath it,
    /// instead of the selection wandering across the screen. Settings > Motion turns this off.
    /// </summary>
    private bool ShelfIsAnchored(FrameworkElement element) =>
        _screen == Screen.Home && !DesktopHome && _preferences.AnchoredShelves && _theme.Layout != HomeLayout.Grid && element is Button { Tag: GameEntry };

    private void AnchorShelf(Button tile)
    {
        // Only keyboard and controller focus: a click should not slide the shelf out from under the pointer.
        if (!ShelfIsAnchored(tile) || tile.FocusState == FocusState.Pointer)
            return;
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            if (tile.XamlRoot is null || !tile.IsLoaded)
                return;
            tile.StartBringIntoView(new BringIntoViewOptions
            {
                AnimationDesired = AnimationsEnabled,
                HorizontalAlignmentRatio = 0,
                TargetRect = TileFocusRect(tile),
            });
        });
    }

    private global::Windows.Foundation.Rect TileFocusRect(Button tile)
    {
        var insets = TileEffects.FocusInsets(tile.ActualWidth, tile.ActualHeight, _preferences.FocusScale, _preferences.Focus == FocusStyle.Glow);
        return new global::Windows.Foundation.Rect(-insets.Left, -insets.Top,
            tile.ActualWidth + insets.Left + insets.Right, tile.ActualHeight + insets.Top + insets.Bottom);
    }

    private void UpdateRingColor()
    {
        // The ring is light, warmed by the accent, so it reads on any art.
        var accent = AccentColor();
        static byte Mix(byte value) => (byte)(255 - (255 - value) * .3);
        var color = global::Windows.UI.Color.FromArgb(255, Mix(accent.R), Mix(accent.G), Mix(accent.B));
        if (color == TileEffects.RingColor)
            return;
        TileEffects.RingColor = color;
        TileEffects.ApplyAll();
    }

    // ---- Backdrop and ambient light ----

    private void UpdateBlur() =>
        _backdrop.SetBlur(WorkWallpaperVisible ? 0
            : _graphics.Profile.BlurFor(_screen == Screen.Home ? _theme.Layout : HomeLayout.Grid, _screen == Screen.Details));

    /// <summary>
    /// Washes the aurora in the game's own colors, or in colors around the accent for neutral art and solid themes.
    /// </summary>
    private async void UpdateAmbient(GameEntry? game)
    {
        int request = ++_ambientRequest;
        IReadOnlyList<(byte R, byte G, byte B)> colors = [];
        if (!ShellWorkHome && _theme.Backdrop == BackdropStyle.GameArt && game?.Artwork is { } artwork)
            colors = await ArtworkColors.PaletteAsync(artwork);
        if (request != _ambientRequest)
            return; // Focus moved on while the art was sampled.
        // On the Work desktop the aurora stays Blue Space; art colors only light Play and the console Home.
        colors = DesktopPalette.Current.AmbientColors(ShellWorkHome, colors, _theme.Accent);
        var aurora = ArtworkPalette.Aurora(colors, 6);
        if (aurora.Count == 0)
            return;
        _ambient.SetPalette(aurora);
        _particles.SetColors(aurora[0], aurora[1]);
    }

    private void FrameRateShortcutInvoked(Microsoft.UI.Xaml.Input.KeyboardAccelerator sender, Microsoft.UI.Xaml.Input.KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        _frameRate.Toggle();
    }

    private global::Windows.UI.Color AccentColor() =>
        ThemeBrush("HeliosAccent") is SolidColorBrush brush ? brush.Color : Microsoft.UI.ColorHelper.FromArgb(255, 59, 130, 246);

    /// <summary>Frosted glass on the power card at Balanced and Ultra, when Windows Transparency effects are on.</summary>
    private void ApplyGlass()
    {
        PowerCard.Background = _graphics.Profile.Glass
            ? new AcrylicBrush
            {
                TintColor = Microsoft.UI.ColorHelper.FromArgb(255, 11, 20, 38),
                TintOpacity = .62,
                TintLuminosityOpacity = .85,
                FallbackColor = Microsoft.UI.ColorHelper.FromArgb(0xF2, 11, 20, 38),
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

    private void ShowLaunch(GameEntry game, FrameworkElement? source = null)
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
        if (!FlyCardFrom(source))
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

    /// <summary>
    /// The launch card grows out of the tile (or art) that was played, so the game visibly opens from where it was:
    /// the card starts at the source's exact position and size and glides to the center.
    /// </summary>
    private bool FlyCardFrom(FrameworkElement? source)
    {
        if (!AnimationsEnabled || source is null || source.XamlRoot is null || source.ActualWidth <= 0 || !source.IsLoaded)
            return false;
        LaunchOverlay.UpdateLayout();
        if (LaunchCard.ActualWidth <= 0)
            return false;
        var from = source.TransformToVisual(Root).TransformBounds(new global::Windows.Foundation.Rect(0, 0, source.ActualWidth, source.ActualHeight));
        var to = LaunchCard.TransformToVisual(Root).TransformBounds(new global::Windows.Foundation.Rect(0, 0, LaunchCard.ActualWidth, LaunchCard.ActualHeight));
        if (from.Width <= 0 || to.Width <= 0)
            return false;
        // CenterPoint is the card's center, so translate center to center and scale each axis to the source.
        var offset = new Vector3((float)(from.X + from.Width / 2 - (to.X + to.Width / 2)), (float)(from.Y + from.Height / 2 - (to.Y + to.Height / 2)), 0);
        var scale = new Vector3((float)(from.Width / to.Width), (float)(from.Height / to.Height), 1);
        LaunchCard.CenterPoint = new Vector3((float)LaunchCard.ActualWidth / 2, (float)LaunchCard.ActualHeight / 2, 0);
        LaunchCard.Opacity = 1;
        LaunchCard.Translation = Vector3.Zero;
        LaunchCard.Scale = Vector3.One;
        var compositor = Motion.Compositor;
        var move = compositor.CreateVector3KeyFrameAnimation();
        move.Target = "Translation";
        move.InsertKeyFrame(0, offset);
        move.InsertKeyFrame(1, Vector3.Zero, Motion.EaseOutExpo);
        move.Duration = Motion.Ms(720);
        LaunchCard.StartAnimation(move);
        var grow = compositor.CreateVector3KeyFrameAnimation();
        grow.Target = "Scale";
        grow.InsertKeyFrame(0, scale);
        grow.InsertKeyFrame(1, Vector3.One, Motion.EaseOutExpo);
        grow.Duration = Motion.Ms(720);
        LaunchCard.StartAnimation(grow);
        return true;
    }

    private void HideLaunch(bool animate, bool playSound = false)
    {
        if (!LaunchShowing)
            return;
        if (playSound)
            PlayMenuSound(MenuCue.Back);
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

    private void LaunchOverlayTapped(object sender, Microsoft.UI.Xaml.Input.TappedRoutedEventArgs args) =>
        HideLaunch(animate: true, playSound: true);

    // ---- Settings: Graphics quality ----

    private void BuildQualityRow()
    {
        var style = AppResources.Get<Style>("HeliosPill");
        foreach (var quality in GraphicsProfile.Levels)
        {
            var button = new Button { Content = GraphicsProfile.Label(quality), Style = style };
            button.Click += (_, _) =>
            {
                PlayMenuSound(MenuCue.Confirm);
                SetGraphicsQuality(quality, persist: true);
            };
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
