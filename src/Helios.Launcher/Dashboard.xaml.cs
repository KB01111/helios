using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;

namespace Helios_Launcher;

public sealed partial class Dashboard : Page
{
    private enum Screen { Home, Library, Settings, Details, Picker }

    private readonly MainWindow _window;
    private readonly Controller _controller;
    private readonly DispatcherQueueTimer _clock;
    private readonly DispatcherQueueTimer _backdropDelay;
    private readonly DispatcherQueueTimer _backgroundDelay;
    private Screen _screen;
    private Screen _returnScreen;
    private GameEntry? _selected;
    private GameEntry? _featured;
    private GameEntry? _pendingBackdrop;
    private string? _backdropPath;
    private IReadOnlyList<GameEntry> _games = [];
    private string? _returnFocusId;
    private bool _ready;
    private bool _compact;
    private LibraryFilter _filter;
    private readonly Dictionary<LibraryFilter, Button> _chips = [];

    private readonly LaunchRequest _launch;

    internal Dashboard(MainWindow window, LaunchRequest launch, ConsoleTheme? savedTheme, bool desktopFullScreen, bool shellInWindow)
    {
        _window = window;
        _launch = launch;
        _shellInWindow = shellInWindow;
        // Until the saved preferences load, a change made early must not save the window switch back to its default.
        _preferences = UiPreferences.Default with { ShellInWindow = shellInWindow };
        // Matches the window mode MainWindow applies next; FullScreenChanged corrects it if that differs.
        _shellHome = Inspection.Shell || UiPreferences.PresentsAsShell(XboxMode.IsActive() == true,
            !Inspection.Enabled && (desktopFullScreen || launch.FromStartupTask || launch.FromGamingShell), shellInWindow);
        DesktopFullScreenPreference = desktopFullScreen;
        _xboxModeWasActive = XboxMode.IsActive() == true;
        CreateGraphics();
        InitializeComponent();
        InitializeLifecycle();
        Root.AddHandler(PointerPressedEvent, new PointerEventHandler(RootPointerPressed), handledEventsToo: true);
        InitializeGraphics();
        PrepareIntro();
        _controller = new Controller(DispatcherQueue);
        _controller.ActionReceived += HandleController;
        _clock = DispatcherQueue.CreateTimer();
        _clock.Interval = TimeSpan.FromSeconds(15);
        _clock.Tick += (_, _) => UpdateClock();
        _backdropDelay = DispatcherQueue.CreateTimer();
        _backdropDelay.Interval = TimeSpan.FromMilliseconds(90);
        _backdropDelay.IsRepeating = false;
        _backdropDelay.Tick += (_, _) => ApplyBackdrop(_pendingBackdrop);
        // A short grace period keeps quick Alt+Tab or Game Bar peeks from thrashing the process mode.
        _backgroundDelay = DispatcherQueue.CreateTimer();
        _backgroundDelay.Interval = TimeSpan.FromSeconds(3);
        _backgroundDelay.IsRepeating = false;
        _backgroundDelay.Tick += (_, _) => EnterBackground();
        BuildFilterChips();
        BuildAppearance();
        InitializePreferences();
        ApplyTheme(savedTheme ?? ConsoleTheme.Default, persist: false);
        Loaded += LoadLibrary;
        _window.Activated += WindowActivated;
        _window.XboxModeChanged += XboxModeChanged;
        _window.FullScreenChanged += () => RefreshShellPresentation(force: false);
        _window.Closed += (_, _) =>
        {
            _closed = true;
            _scanCancellation?.Cancel();
            _updateCancellation.Cancel();
            StopBluetoothScan();
            _controller.SetActive(false);
            _clock.Stop();
            _backgroundDelay.Stop();
            _backdropDelay.Stop();
            CancelWallpaperAccentLoad();
        };
        ObserveContrastSettings();
        InitializeShell();
        InitializeOverlay();
        InitializeSwitcher();
        InitializeTiling();
        InitializeDesktop();
        InitializeWorkspaces();
        InitializeBar();
        InitializeControlCenter();
        InitializePalette();
        InitializeShellHub();
        UpdateClock();
        _clock.Start();
        UpdateXboxChrome();
    }

    private void WindowActivated(object sender, WindowActivatedEventArgs args)
    {
        bool active = args.WindowActivationState != WindowActivationState.Deactivated;
        bool returning = active && !_windowActive && _deactivatedAt != 0
            && Environment.TickCount64 - _deactivatedAt > 350 && _overlay?.IsOpen != true;
        if (!active && _windowActive)
            _deactivatedAt = Environment.TickCount64;
        _windowActive = active;
        UpdateControllerPolling();
        if (!active)
        {
            CancelWallpaperAccentLoad();
            ClosePalette(animate: false);
            CloseIsland(animate: false);
            CloseControlCenter(animate: false);
            StopPluginRefresh();
            UpdateDock(); // Stops reading windows while something else is in front.
            _scanCancellation?.Cancel();
            _backdropDelay.Stop();
            // The game took over: the splash has done its job.
            HideLaunch(animate: false);
            if (_overlay?.IsOpen != true)
                _backgroundDelay.Start();
            ForegroundChanged();
            return;
        }
        _backgroundDelay.Stop();
        _lifecycle.SetOverlay(false);
        _lifecycle.SetForeground(ForegroundKind.Helios);
        _graphics.SetSuspended(false);
        CheckGameHdr();
        if (returning)
            AnimateReturn();
        if (ProcessMode.IsBackground)
            ApplyProcessMode(false);
        _clock.Start();
        ResumeBar();
        UpdateDock();
        UpdateVolumeStatus(); // The volume may have changed in a game or an app.
        _ = RefreshPluginWidgetsAsync();
        UpdateClock();
        UpdateBattery();
        UpdateXboxChrome();
        if (ShellPlayHome && _screen == Screen.Home)
            _ = RefreshPlayHeroAsync();
        ApplyBackdrop(_pendingBackdrop);
        if (_refreshPending)
            _ = RefreshLibraryAsync();
        if (returning && BluetoothPageOpen)
            _ = RefreshBluetoothAsync();
        if (_screen == Screen.Settings)
            _ = RefreshStartupAsync();
    }

    /// <summary>A game (or another app) has the foreground: stop timers, drop cached art and yield CPU and memory.</summary>
    private void EnterBackground()
    {
        if (_picking || _overlay?.IsOpen == true || _switcher?.IsOpen == true)
        {
            _lifecycle.SetOverlay(_overlay?.IsOpen == true || _switcher?.IsOpen == true);
            return; // A file picker, the overlay or the switcher owns the foreground; Helios is still in use.
        }
        ClassifyForeground(ReadForeground().Route);
        _clock.Stop();
        _graphics.SetSuspended(true); // Stops ambient drift and frees the backdrop's GPU surfaces.
        Tile.TrimCache();
        ShellIcons.Trim();
        ApplyProcessMode(true);
    }

    private void XboxModeChanged()
    {
        bool active = XboxMode.IsActive() == true;
        bool left = _xboxModeWasActive && !active;
        // Leaving Xbox mode by any route returns to Windows: Helios steps aside instead of covering the desktop.
        OnXboxModeTransition(active);
        // A presentation change already re-rendered the shell (FullScreenChanged); only force it when nothing moved.
        bool presented = !left && _window.SetFullScreen(active || DesktopFullScreenPreference);
        RefreshShellPresentation(force: !presented && !left);
        UpdateXboxChrome();
        RenderModeSwitch();
        UpdateControllerPolling(); // Alt+Tab belongs to the Helios switcher only in Xbox mode.
        UpdateAppsHint();
        if (XboxMode.IsActive() != true && PowerMenuOpen)
            ClosePowerMenu(); // "Return to desktop" choices no longer apply.
        if (_screen == Screen.Settings)
            _ = RefreshStartupAsync();
    }

    /// <summary>
    /// Helios presents as the shell (Work and Play, dock, wallpaper, quick controls) as the Xbox mode home, full screen
    /// on the regular desktop, where it stands in for the Windows desktop, and, unless Settings > Desktop turns it off,
    /// in a window on the Windows desktop too. With that switch off, a window keeps the classic Home.
    /// </summary>
    private void RefreshShellPresentation(bool force)
    {
        bool shell = Inspection.Shell || UiPreferences.PresentsAsShell(XboxMode.IsActive() == true, _window.IsFullScreen, _shellInWindow);
        if (shell == _shellHome && !force)
            return;
        _shellHome = shell;
        if (!IsLoaded || _closed)
            return; // The first render reads the flag.
        ApplyHomeFocus();
        ApplyWorkspaceGraphics();
        RenderWorkspaces();
        ApplyHomeSurface(); // Shows or hides the desktop, the dock and the quiet footer for the new presentation.
        RenderHomeTabs();
        if (_screen == Screen.Home)
        {
            RefreshHomeHero();
            DispatcherQueue.TryEnqueue(RestoreFocus);
        }
        UpdateBlur();
        ApplyBackdropBrightness();
        ApplyBackdrop(_pendingBackdrop);
        UpdateHints();
    }

    private void UpdateXboxChrome()
    {
        bool active = InHeliosMode;
        // In Helios mode, closing Helios would leave an empty session, so the button returns to Windows instead.
        ExitGlyph.Glyph = active ? "\uE7F4" : "\uE8BB";
        AutomationPropertiesHelper.SetName(ExitButton, active ? "Return to Windows" : "Exit Helios");
        ToolTipService.SetToolTip(ExitButton, active ? "Return to Windows (Ctrl+Shift+M)" : "Exit Helios");
        HeliosModeButton.Visibility = Visible(!active);
        ExitLabel.Visibility = Visible(active && _size.Width >= 850);
        AboutExitButton.Content = XboxMode.IsManagedHome() ? "Close Helios" : "Exit Helios";
    }

    private void UpdateClock()
    {
        var now = DateTime.Now;
        Clock.Text = now.ToString(_preferences.Clock24Hour ? "HH:mm" : "t");
        if (BarClockIsland.Visibility == Visibility.Visible)
        {
            BarClockTime.Text = Clock.Text;
            BarClockDate.Text = now.ToString("ddd, MMM d");
        }
        RenderDesktopClock(now);
        if (DesktopClock.Visibility == Visibility.Visible)
        {
            DesktopClockTime.Text = Clock.Text;
            DesktopClockDate.Text = now.ToString("dddd, MMMM d");
        }
    }

    private void RootResized(object sender, SizeChangedEventArgs args)
    {
        bool narrow = args.NewSize.Width < 900;
        double gutter = narrow ? 16 : 40;
        Body.Padding = new Thickness(gutter, 8, gutter, 24);
        ProjectActions.Orientation = args.NewSize.Width < 620 ? Orientation.Vertical : Orientation.Horizontal;
        Footer.Padding = new Thickness(gutter, 8, gutter, narrow ? 10 : 16);
        QuietDesktopFooter(); // Its reserved height follows the padding.
        LayoutSettings(narrow);
        PowerCard.Width = Math.Min(420, Math.Max(280, args.NewSize.Width - 32));
        BackdropHost.CenterPoint = new Vector3((float)args.NewSize.Width / 2, (float)args.NewSize.Height / 2, 0);
        PowerCard.MaxHeight = Math.Max(160, args.NewSize.Height - 32);
        // Keep the hero and the first shelf on screen together, from handhelds (800p) to TVs.
        _size = args.NewSize;
        ApplyLayoutMetrics();
        UpdateBattery();
        // On short screens (handhelds) the backdrop already shows the art, so keep Play above the fold.
        _compact = args.NewSize.Height < 820;
        DetailsArtFrame.Visibility = Visible(!_compact && DetailsImage.Source is not null);
    }

    private void Navigate(Screen screen, MenuCue? cue = null)
    {
        bool changed = _screen != screen;
        if (changed && cue is { } sound)
            PlayMenuSound(sound);
        var previous = _screen;
        _screen = screen;
        if (changed)
            CloseTransientPanels();
        if (screen != Screen.Settings)
            StopBluetoothScan();
        else if (changed && BluetoothPageOpen)
            _ = RefreshBluetoothAsync();
        ApplyHomeSurface();
        LibraryPane.Visibility = Visible(screen == Screen.Library);
        SettingsPane.Visibility = Visible(screen == Screen.Settings);
        DetailsPane.Visibility = Visible(screen == Screen.Details);
        PickerPane.Visibility = Visible(screen == Screen.Picker);
        if (screen != Screen.Library)
            KeyboardPane.Visibility = Visibility.Collapsed;
        ContentScroll.ChangeView(null, 0, null, disableAnimation: true);
        RenderHomeTabs();
        UpdateBlur();
        ApplyBackdropBrightness();
        if (changed)
            AnimateIn(screen switch
            {
                Screen.Home => DesktopHome ? DesktopArea : HomePane,
                Screen.Library => LibraryPane,
                Screen.Settings => SettingsPane,
                Screen.Details => DetailsPane,
                _ => PickerPane,
            }, previous, screen);
        if (screen == Screen.Settings)
        {
            _ = RefreshStartupAsync();
            if (_settingsPage == SettingsPage.About)
                MaybeCheckUpdates(); // Reopening Settings can reveal the retained About page without a category change.
        }
        if (screen == Screen.Home)
            RefreshHomeHero();
        else if (screen == Screen.Details)
            QueueBackdrop(_selected);
        else if (_shellHome)
            QueueBackdrop(_featured);
        UpdateHints();
        DispatcherQueue.TryEnqueue(RestoreFocus);
    }

    /// <summary>
    /// A shortcut or controller button can change screens (or Work and Play) under an open panel; the search palette,
    /// the Control Center and the media island must not linger over the new view.
    /// </summary>
    private void CloseTransientPanels()
    {
        ClosePalette(animate: true);
        CloseControlCenter(animate: true);
        CloseIsland(animate: false);
    }

    // The selected tab's pill is drawn by the TabIndicator, which springs between tabs.
    private static void SetTab(Button tab, bool selected) =>
        tab.Foreground = selected ? ThemeBrush("TextFillColorPrimaryBrush") : ThemeBrush("HeliosMuted");

    // The app is pinned to the dark theme (App.xaml), so app-level lookups return the active theme brush.
    private static Brush ThemeBrush(string key) => AppResources.Get<Brush>(key);

    private void RestoreFocus()
    {
        if (PowerMenuOpen)
        {
            FocusPowerMenu();
            return;
        }
        if (_returnFocusId is not null && _screen is Screen.Home or Screen.Library)
        {
            UpdateLayout();
            bool focused = _screen == Screen.Library ? FocusTile(GameGrid, _returnFocusId)
                : DesktopHome ? FocusDesktopIcon(_returnFocusId) || FocusTile(DesktopRecent, _returnFocusId)
                : FocusTile(Shelf, _returnFocusId) || FocusTile(AppsShelf, _returnFocusId) || FocusTile(Favorites, _returnFocusId);
            _returnFocusId = null;
            if (focused)
                return;
        }

        Control control = _screen switch
        {
            Screen.Home when ShellWorkHome && UseCompactProjects && CompactProjectsButton.Visibility == Visibility.Visible && ActiveWorkspace?.ProjectRoot is not null => CompactProjectsButton,
            Screen.Home when ShellWorkHome && ActiveWorkspace?.ProjectRoot is not null => ProjectPills.Children.OfType<Button>()
                .FirstOrDefault(button => (string?)button.Tag == _activeWorkspaceId) ?? DockStart,
            // While a Steam window is being verified, Resume is disabled and cannot take focus.
            Screen.Home when ShellPlayHome => HeroAction.IsEnabled ? HeroAction
                : HeroBrowse.Visibility == Visibility.Visible ? HeroBrowse : XboxPlayTab,
            Screen.Home when DesktopHome => DesktopIconButton(DesktopIcons.TryGetElement(0))
                ?? TileButton(DesktopRecent.TryGetElement(0)) ?? DockStart,
            Screen.Home => _games.Count > 0 && TileButton(Shelf.TryGetElement(0)) is { } first ? first
                : TileButton(AppsShelf.TryGetElement(0)) is { } app ? app : HeroAction,
            Screen.Library => _games.Count == 0 ? AddButton : TileButton(GameGrid.TryGetElement(0)) ?? _chips[_filter],
            Screen.Settings => _settingsButtons[_settingsPage],
            Screen.Details => PlayButton.IsEnabled ? PlayButton : BackButton,
            Screen.Picker => WindowsPicker,
            _ => HomeTab,
        };
        control.Focus(FocusState.Programmatic);
    }

    /// <summary>The on-screen Home tile for a game, if one is realized.</summary>
    private Button? RealizedTile(string id)
    {
        foreach (var repeater in new[] { Shelf, Favorites, DesktopRecent })
        {
            if (repeater.ItemsSource is not Tile[] tiles)
                continue;
            int index = Array.FindIndex(tiles, tile => tile.Game.Id == id);
            if (index >= 0 && TileButton(repeater.TryGetElement(index)) is Button button)
                return button;
        }
        return null;
    }

    private static bool FocusTile(ItemsRepeater repeater, string id)
    {
        if (repeater.ItemsSource is not Tile[] tiles)
            return false;
        int index = Array.FindIndex(tiles, tile => tile.Game.Id == id);
        if (index < 0)
            return false;
        if (TileButton(repeater.GetOrCreateElement(index)) is not { } control)
            return false;
        control.StartBringIntoView(new BringIntoViewOptions { AnimationDesired = false });
        return control.Focus(FocusState.Programmatic);
    }

    private void ShowHome()
    {
        bool desktop = DesktopHome;
        bool grid = _theme.Layout == HomeLayout.Grid;
        var shelf = LibraryViews.HomeShelf(_games, grid ? int.MaxValue : 24);
        var favorites = _theme.Layout == HomeLayout.Shelves ? LibraryViews.Favorites(_games) : [];
        var style = HomeTileStyle;
        bool anyRecent = shelf.Any(game => game.LastLaunch is not null);
        if (_featured is null || !_games.Any(game => game.Id == _featured.Id))
            _featured = shelf.FirstOrDefault();
        else
            _featured = _games.First(game => game.Id == _featured.Id);
        ShelfTitle.Text = grid ? "All games" : anyRecent ? "Jump back in" : "Your games";
        Shelf.ItemsSource = shelf.Select(game => new Tile(game, style)).ToArray();
        ShowApps();
        Favorites.ItemsSource = favorites.Select(game => new Tile(game, style)).ToArray();
        ShelfRow.Visibility = Visible(!desktop && !ShellWorkHome && shelf.Count > 0);
        FavoritesRow.Visibility = Visible(!desktop && !ShellWorkHome && favorites.Count > 0);
        if (_screen == Screen.Home)
            RefreshHomeHero();
    }

    private void RefreshHomeHero()
    {
        if (ShellPlayHome)
            _ = RefreshPlayHeroAsync();
        else
        {
            HeroBrowse.Visibility = Visibility.Collapsed;
            UpdateHero(_featured);
        }
    }

    private void UpdateHero(GameEntry? game)
    {
        HeroSource.Text = game is null ? "HELIOS" : Tile.SourceLabel(game.Source).ToUpperInvariant();
        HeroTitle.Text = game?.Title ?? "Your games";
        HeroDescription.Text = game is null
            ? "Import your installed games or add your own."
            : !game.IsAvailable ? "Unavailable. Refresh the library or reinstall it."
            : game.IsFavorite ? $"{Tile.LastPlayed(game.LastLaunch, game.IsApp)} · Favorite" : Tile.LastPlayed(game.LastLaunch, game.IsApp);
        HeroActionText.Text = game is null ? "Browse library" : game.IsApp ? "Open" : "Play";
        HeroActionGlyph.Glyph = game is null ? "\uE8F1" : game.IsApp ? "\uE8A7" : "\uE768";
        HeroAction.IsEnabled = game is null || game.IsAvailable;
        HeroDetails.Visibility = Visible(game is not null);
        AnimateHero(game);
        if (_screen == Screen.Home)
            QueueBackdrop(game);
    }

    private void QueueBackdrop(GameEntry? game)
    {
        _pendingBackdrop = game;
        _backdropDelay.Stop();
        if (_windowActive && !_suspended)
            _backdropDelay.Start();
    }

    // Store logos are icons, not scenery, so only real artwork becomes the ambient backdrop.
    private void ApplyBackdrop(GameEntry? game)
    {
        if (_shellHome)
            ReadContrastSettings();
        string? path = HideXboxArtwork ? null : _theme.Backdrop switch
        {
            BackdropStyle.Picture => _theme.Picture,
            BackdropStyle.Solid => null,
            _ when WorkWallpaperVisible => WorkWallpaper,
            _ => game is { Source: not (GameSource.Windows or GameSource.App) } ? game.Artwork : null,
        };
        RenderArtworkVisibility();
        // One wallpaper-accent setting for both homes; with artwork hidden (high contrast) the path is null and the
        // theme accent comes back.
        if (_preferences.MatchWallpaper && _screen == Screen.Home)
            _ = MatchWallpaperAccentAsync(path);
        if (!_graphics.Suspended && !HideXboxArtwork)
            UpdateAmbient(WorkWallpaperVisible ? null : game);
        if (path == _backdropPath)
            return;
        _backdropPath = path;
        _backdrop.Show(path);
    }

    private void ShowLibrary()
    {
        if (!_ready)
            return;
        var tiles = LibraryViews.Filter(_games, Search.Text, _filter).Select(game => new Tile(game, GridTileStyle)).ToArray();
        if (GameGrid.ItemsSource is Tile[] shown && shown.Length == tiles.Length
            && shown.Zip(tiles).All(pair => pair.First.Game == pair.Second.Game && pair.First.Style == pair.Second.Style))
        {
            // Same tiles (a refresh found nothing new): keep the realized tiles, their focus and their effects.
            LibraryCount.Text = CountLabel(tiles.Length);
            return;
        }
        GameGrid.ItemsSource = tiles;
        LibraryCount.Text = CountLabel(tiles.Length);
        EmptyLibrary.Visibility = Visible(tiles.Length == 0);
        EmptyLibrary.Text = _filter == LibraryFilter.Apps
            ? "No apps yet. Refresh the library, or add one with Add file or Installed app."
            : _games.Count == 0 ? "No games yet. Add a game or refresh the library." : "No games match this view.";
    }

    /// <summary>"12 games" or "3 of 12": game views count games, the Apps view counts apps.</summary>
    private string CountLabel(int shown)
    {
        bool apps = _filter == LibraryFilter.Apps;
        int total = _filter == LibraryFilter.Favorites ? _games.Count : _games.Count(game => game.IsApp == apps);
        return shown == total ? $"{total} {(apps ? "apps" : "games")}" : $"{shown} of {total}";
    }

    private void BuildFilterChips()
    {
        foreach (var filter in LibraryViews.Filters)
        {
            var chip = new Button
            {
                Content = LibraryViews.Label(filter),
                Style = AppResources.Get<Style>("HeliosPill"),
                Tag = filter,
            };
            chip.Click += (_, _) => SetFilter(filter, fromInput: true);
            _chips[filter] = chip;
            FilterChips.Children.Add(chip);
        }
        RenderChips();
    }

    private void SetFilter(LibraryFilter filter, bool fromInput = false)
    {
        bool changed = _filter != filter;
        if (changed && fromInput)
            PlayMenuSound(MenuCue.Switch);
        _filter = filter;
        RenderChips();
        ShowLibrary();
        if (changed && _screen == Screen.Library)
            DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () => StaggerTiles(Screen.Library, 0));
    }

    private void RenderChips()
    {
        foreach (var (filter, chip) in _chips)
        {
            bool selected = filter == _filter;
            StyleChip(chip, selected);
            AutomationPropertiesHelper.SetName(chip, selected ? $"{LibraryViews.Label(filter)}, selected filter" : $"{LibraryViews.Label(filter)} filter");
        }
    }

    private void UpdateDetails()
    {
        if (_selected is not { } game)
            return;
        DetailsSource.Text = Tile.SourceLabel(game.Source).ToUpperInvariant();
        DetailsTitle.Text = game.Title;
        DetailsMeta.Text = game.IsAvailable ? Tile.LastPlayed(game.LastLaunch, game.IsApp) : "Unavailable. Refresh the library or add it again.";
        PlayText.Text = game.IsApp ? "Open" : "Play";
        PlayGlyph.Glyph = game.IsApp ? "\uE8A7" : "\uE768";
        DetailsTarget.Text = game.Source == GameSource.Steam ? $"Steam app {game.Target}" : game.Target;
        DetailsImage.Source = Tile.LoadArtwork(game.Artwork, 1040);
        DetailsImage.Stretch = game.Source is GameSource.Windows or GameSource.App ? Stretch.Uniform : Stretch.UniformToFill;
        DetailsArtFrame.Visibility = Visible(!_compact && DetailsImage.Source is not null);
        PlayButton.IsEnabled = game.IsAvailable;
        FavoriteGlyph.Glyph = game.IsFavorite ? "\uE735" : "\uE734";
        FavoriteText.Text = game.IsFavorite ? "Favorited" : "Favorite";
        RemoveButton.Visibility = Visible(game.Source == GameSource.Manual || game.IsPinned);
    }

    private void TileClicked(object sender, RoutedEventArgs args)
    {
        if (sender is not Button { Tag: GameEntry game })
            return;
        OpenDetails(game);
    }

    private void TileContextRequested(UIElement sender, ContextRequestedEventArgs args)
    {
        if (sender is not Button { Tag: GameEntry game } tile || PowerMenuOpen || IntroShowing)
            return;
        ShowMenu(GameMenu(game, tile), tile, args);
        args.Handled = true;
    }

    /// <summary>Play or open, favorite, details and workspace membership for a game or app.</summary>
    private MenuFlyout GameMenu(GameEntry game, FrameworkElement tile)
    {
        var menu = new MenuFlyout();
        var play = new MenuFlyoutItem { Text = game.IsApp ? "Open" : "Play", IsEnabled = game.IsAvailable };
        play.Click += async (_, _) => await LaunchAsync(game, tile);
        menu.Items.Add(play);
        var favorite = new MenuFlyoutItem { Text = game.IsFavorite ? "Remove from favorites" : "Add to favorites" };
        favorite.Click += async (_, _) => await ToggleFavoriteAsync(game);
        menu.Items.Add(favorite);
        var details = new MenuFlyoutItem { Text = "Details" };
        details.Click += (_, _) => OpenDetails(game);
        menu.Items.Add(details);
        if (_workspaces.Count > 0)
        {
            var workspaces = new MenuFlyoutSubItem { Text = "Workspaces" };
            foreach (var workspace in _workspaces)
            {
                bool member = workspace.Items.Any(item => item.Kind == WorkspaceItemKind.App && item.Target == game.Id);
                var toggle = new ToggleMenuFlyoutItem { Text = workspace.Name, IsChecked = member };
                string id = workspace.Id;
                toggle.Click += (_, _) => ToggleWorkspaceApp(id, game);
                workspaces.Items.Add(toggle);
            }
            menu.Items.Add(workspaces);
        }
        return menu;
    }

    private void OpenDetails(GameEntry game)
    {
        _selected = game;
        _returnScreen = _screen is Screen.Home or Screen.Library ? _screen : Screen.Home;
        UpdateDetails();
        Navigate(Screen.Details, MenuCue.Confirm);
    }

    private void TileFocused(object sender, RoutedEventArgs args)
    {
        if (sender is not Button { Tag: GameEntry game } tile)
            return;
        if (TileEffects.For(tile) is { } effects)
            effects.SetFocus(true);
        else
            tile.BorderThickness = new Thickness(3);
        // Shelves have no scrollbar: the focused tile glides to the middle of its row instead.
        if (_screen == Screen.Home)
            tile.StartBringIntoView(new BringIntoViewOptions
            {
                AnimationDesired = AnimationsEnabled,
                HorizontalAlignmentRatio = .5,
                TargetRect = TileFocusRect(tile),
            });
        if (_screen == Screen.Home)
        {
            if (!_shellHome)
            {
                _featured = game;
                UpdateHero(game);
            }
            AnchorShelf(tile);
        }
        else if (_screen == Screen.Library)
        {
            QueueBackdrop(game);
        }
    }

    private void TileUnfocused(object sender, RoutedEventArgs args)
    {
        if (sender is not Button tile)
            return;
        if (TileEffects.For(tile) is { } effects)
            effects.SetFocus(false);
        else
            tile.BorderThickness = new Thickness(0);
    }

    private void Back()
    {
        if (PowerMenuOpen)
        {
            ClosePowerMenu(playSound: true);
        }
        else if (LaunchShowing)
        {
            HideLaunch(animate: true, playSound: true);
        }
        else if (KeyboardPane.Visibility == Visibility.Visible)
        {
            PlayMenuSound(MenuCue.Back);
            KeyboardPane.Visibility = Visibility.Collapsed;
            SearchKeys.Focus(FocusState.Programmatic);
        }
        else if (_screen == Screen.Details)
        {
            _returnFocusId = _selected?.Id;
            Navigate(_returnScreen, MenuCue.Back);
        }
        else if (_screen is Screen.Library or Screen.Settings)
        {
            Navigate(Screen.Home, MenuCue.Back);
        }
        else if (_screen == Screen.Picker)
        {
            Navigate(Screen.Library, MenuCue.Back);
        }
    }

    private void UpdateHints()
    {
        // Keyboard and mouse first: keys are shown until a controller is used (when adaptive hints are on).
        bool controllerHints = _controllerInput && _controllerEnabled && _adaptiveHints;
        var select = InputHints.Of("Select", "Enter", "A");
        var back = InputHints.Of("Back", "Esc", "B");
        var search = InputHints.Of("Search", "Ctrl+K", "X");
        var favorite = InputHints.Of("Favorite", "Ctrl+D", "Y");
        var tabs = InputHints.Of("Tabs", "Ctrl+Tab", "LB RB");
        InputHints.Hint[] hints = PowerMenuOpen || ControlCenterOpen ? [select, InputHints.Of("Close", "Esc", "B")] : _screen switch
        {
            Screen.Home => [InputHints.Of("Select", string.Empty, "A"), search, InputHints.Of("Favorite", string.Empty, "Y"), tabs,
                InputHints.Of("Home menu", "Ctrl+Shift+H", string.Empty), InputHints.Of("Control Center", "Ctrl+Shift+A", "View"),
                InputHints.Of(InHeliosMode ? "Windows" : "Gaming Mode", "Ctrl+Shift+M", string.Empty)],
            Screen.Library => [InputHints.Of("Select", string.Empty, "A"), search, back, favorite,
                InputHints.Of("Actions", "Right-click", string.Empty), InputHints.Of("Filter", string.Empty, "LT RT")],
            Screen.Details => [select, back, favorite],
            _ => [InputHints.Of("Move", "Tab", string.Empty), select, back, InputHints.Of("Tabs", string.Empty, "LB RB")],
        };
        // Many things refresh the hints; only a real change rebuilds them and plays the entrance, so the footer
        // never blinks while nothing in it changed.
        string key = (controllerHints ? "pad|" : "keys|") + string.Join("|", hints.Select(hint =>
            $"{hint.Label}:{string.Join('+', hint.Keys)}:{string.Join('+', hint.Buttons)}"));
        bool changed = key != _hintsKey;
        _hintsKey = key;
        if (changed)
            InputHints.Render(Hints, hints, controllerHints);
        FitShellFooter();
        if (changed && AnimationsEnabled)
            Motion.Enter(Hints, new Vector3(0, 4, 0), 260, fromOpacity: .4f);
    }

    private string? _hintsKey;

    private static Visibility Visible(bool show) => show ? Visibility.Visible : Visibility.Collapsed;

    private void HomeClicked(object sender, RoutedEventArgs args)
    {
        if (_shellHome)
            ShowShellHome(HomeFocus.Work);
        else
        {
            RestoreRequestedHome();
            Navigate(Screen.Home, MenuCue.Switch);
        }
    }
    private void LibraryClicked(object sender, RoutedEventArgs args) => Navigate(Screen.Library, MenuCue.Switch);
    private void SettingsClicked(object sender, RoutedEventArgs args) => Navigate(Screen.Settings, MenuCue.Switch);
    private void BackClicked(object sender, RoutedEventArgs args) => Back();
    private void SearchChanged(object sender, TextChangedEventArgs args) => ShowLibrary();
    private void HeroDetailsClicked(object sender, RoutedEventArgs args)
    {
        if ((ShellPlayHome ? _playGame : _featured) is { } game)
            OpenDetails(game);
    }

    /// <summary>Header button: Exit on the desktop, Return to Windows in Helios mode (closing would leave an empty session).</summary>
    private async void ExitClicked(object sender, RoutedEventArgs args)
    {
        if (!InHeliosMode)
            _window.CloseForReal();
        else
            await LeaveHeliosModeAsync();
    }

    /// <summary>Settings > About: in Xbox mode, closing Helios needs confirmation.</summary>
    private void AboutExitClicked(object sender, RoutedEventArgs args)
    {
        if (!XboxMode.IsManagedHome())
            _window.CloseForReal();
        else
            OpenPowerMenu(fromClose: true);
    }
}

internal static class AutomationPropertiesHelper
{
    internal static void SetName(DependencyObject element, string name) =>
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(element, name);
}
