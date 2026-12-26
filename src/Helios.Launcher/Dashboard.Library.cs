using System.Diagnostics;
using System.ComponentModel;
using System.Runtime.InteropServices;
using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.Data.Sqlite;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Win32;
using Windows.Storage.Pickers;
using WinRT.Interop;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private LibraryStore? _store;
    private readonly SemaphoreSlim _libraryWrites = new(1);
    private CancellationTokenSource? _scanCancellation;
    private bool _refreshPending;
    private bool _refreshing;
    private bool _closed;
    private bool _picking;
    private bool _pickingApps;
    private bool _launching;
    private long _lastLaunchAttempt = long.MinValue;
    private string ArtworkDirectory => Path.Combine(_window.DataDirectory, "artwork");
    private string AppIconDirectory => Path.Combine(_window.DataDirectory, "artwork", "apps");

    private async void LoadLibrary(object sender, RoutedEventArgs args)
    {
        Loaded -= LoadLibrary;
        Navigate(_launch.Target == LaunchTarget.Library ? Screen.Library : Screen.Home);
        if (_launch.Target is LaunchTarget.Settings or LaunchTarget.Play)
            _pendingTarget = _launch; // These destinations need the loaded preferences.
        StartIntro();
        try
        {
            var (store, quarantined) = await Task.Run(() => LibraryStore.OpenOrRecover(Path.Combine(_window.DataDirectory, "library.db")));
            if (_closed)
                return;
            var saved = await Task.Run(() => (
                Games: store.ReadGames(),
                Settings: LibraryStore.PeekSettings(Path.Combine(_window.DataDirectory, "library.db"),
                    "fullScreen", ThemeSetting, ControllerSetting, AdaptiveHintsSetting,
                    GraphicsProfile.SettingKey, OverlayPolicy.SettingKey, SwitcherPolicy.SettingKey, UiPreferences.SettingKey,
                    CodingAppSetting, DesktopReplacement.SettingKey, HeliosModeSession.SettingKey, WelcomeSetting, AccentRevisionSetting, AutoUpdateCheckSetting, LastUpdateCheckSetting)));
            if (_closed)
                return;
            _store = store;
            LoadFullScreenPreference(store, saved.Settings.GetValueOrDefault("fullScreen"));
            LoadInputSettings(saved.Settings);
            LoadGraphicsQuality(saved.Settings);
            LoadPreferences(saved.Settings);
            LoadWelcome(saved.Settings);
            LoadDesktopReplacement(saved.Settings);
            LoadHeliosMode(saved.Settings); // After the replacement: leaving defers to it.
            LoadOverlaySetting(saved.Settings);
            LoadSwitcherSetting(saved.Settings);
            _games = saved.Games;
            string? codingApp = saved.Settings.GetValueOrDefault(CodingAppSetting);
            _preferredCodingApp = _persistedCodingApp =
                ProductivityApps.CodingAppIds.Contains(codingApp) && codingApp != ProductivityApps.DefaultCodingAppId
                    ? codingApp : null;
            var theme = SavedTheme(saved.Settings.GetValueOrDefault(ThemeSetting), saved.Settings.GetValueOrDefault(AccentRevisionSetting),
                out bool adopted);
            ApplyTheme(theme ?? ConsoleTheme.Default, persist: false);
            if (adopted)
                _ = SaveAccentRevisionAsync(store, theme);
            _ready = true;
            LoadUpdateSettings(saved.Settings);
            AdoptShellAccent(startup: true); // theme.json, shared with the desktop shell, is canonical for the accent.
            _lifecycle.StartupComplete();
            ApplySound();
            UpdateAltTabHook(); // Saved preferences are in: tiling may start now.
            UpdateLibraryViews();
            _ = LoadWorkspacesAsync(store);
            XboxMode.WriteActivation(_window.DataDirectory, "LibraryReady", _window.StartupElapsedMilliseconds);
            IntroLibraryReady();
            if (quarantined is not null)
            {
                RecoveryText.Text = $"The game library was damaged and a new one was created. Favorites need to be set again. The old copy is {Path.GetFileName(quarantined)} in the Helios data folder.";
                RecoveryText.Visibility = Visibility.Visible;
            }
            await RefreshLibraryAsync();
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not open the game library. {error.Message}";
            _ready = true; // Show the dashboard (Settings and power still work) instead of holding on the intro.
            _lifecycle.StartupComplete();
            ApplySound();
            UpdateAltTabHook(); // Saved preferences are in: tiling may start now.
            IntroLibraryReady();
        }
    }

    private async Task RefreshLibraryAsync()
    {
        if (_store is not { } store || _closed)
            return;
        _refreshPending = true;
        bool active = _windowActive || Inspection.Enabled;
        if (_refreshing || !active || _suspended)
            return;
        _refreshing = true;
        RefreshButton.IsEnabled = false;
        try
        {
            while (_refreshPending && (_windowActive || Inspection.Enabled) && !_suspended && !_closed)
            {
                _refreshPending = false;
                using var cancellation = new CancellationTokenSource();
                _scanCancellation = cancellation;
                try
                {
                    await ScanLibraryAsync(store, cancellation.Token);
                }
                catch (OperationCanceledException) when (cancellation.IsCancellationRequested)
                {
                    _refreshPending = true;
                }
                finally
                {
                    _scanCancellation = null;
                }
            }
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Refresh failed. Your saved library is still available. {error.Message}";
        }
        finally
        {
            _refreshing = false;
            RefreshButton.IsEnabled = true;
        }
    }

    private async Task ScanLibraryAsync(LibraryStore store, CancellationToken cancellation)
    {
        Status.Text = "Scanning installed games…";
        var inventory = await Task.Run(async () =>
        {
            var pins = store.ReadPinnedWindowsTargets();
            using var user = Registry.CurrentUser.OpenSubKey(@"Software\Valve\Steam");
            using var machine = Registry.LocalMachine.OpenSubKey(@"SOFTWARE\WOW6432Node\Valve\Steam");
            var steamRoot = user?.GetValue("SteamPath") as string ?? machine?.GetValue("InstallPath") as string;
            var steam = SteamLibrary.Scan(steamRoot, cancellation);
            var windows = await WindowsGameLibrary.ScanAsync(ArtworkDirectory, pins, cancellation: cancellation);
            var apps = await ProductivityLibrary.ScanAsync(AppIconDirectory, cancellation);
            return (Steam: steam, Windows: windows, Apps: apps, Pins: pins, HasSteam: steamRoot is not null);
        }, cancellation);

        bool applied = false;
        await UpdateGamesAsync(store, () =>
        {
            cancellation.ThrowIfCancellationRequested();
            store.ApplyScan(GameSource.Steam, inventory.Steam.Games, inventory.Steam.Complete);
            cancellation.ThrowIfCancellationRequested();
            applied = store.ApplyWindowsScan(inventory.Windows, inventory.Pins);
            cancellation.ThrowIfCancellationRequested();
            store.ApplyScan(GameSource.App, inventory.Apps.Games, inventory.Apps.Complete);
        });
        if (_closed)
            return;
        _refreshPending |= !applied;
        int available = _games.Count(game => game.IsAvailable && !game.IsApp);
        bool complete = applied && (!inventory.HasSteam || inventory.Steam.Complete) && inventory.Windows.Complete && inventory.Apps.Complete;
        _routineStatus = $"{available} available";
        Status.Text = complete ? _routineStatus : $"{available} available · Some sources could not finish scanning";
    }

    private async Task UpdateGamesAsync(LibraryStore store, Action write)
    {
        await _libraryWrites.WaitAsync();
        try
        {
            if (_closed)
                return;
            var games = await Task.Run(() =>
            {
                write();
                return store.ReadGames();
            });
            if (!_closed)
            {
                _games = games;
                UpdateLibraryViews();
                PublishShellProjects(); // Workspace apps resolve against the library in the shell's snapshot.
            }
        }
        finally
        {
            _libraryWrites.Release();
        }
    }

    private async Task<bool> SaveSettingAsync(LibraryStore store, string key, string value, string name)
    {
        await _libraryWrites.WaitAsync();
        try
        {
            await Task.Run(() => store.SetSetting(key, value));
            return true;
        }
        catch (SqliteException error)
        {
            if (!_closed)
                Status.Text = $"The {name} could not be saved. {error.Message}";
            return false;
        }
        finally
        {
            _libraryWrites.Release();
        }
    }

    private void UpdateLibraryViews()
    {
        var focusedId = XamlRoot is not null && Microsoft.UI.Xaml.Input.FocusManager.GetFocusedElement(XamlRoot)
            is Button { Tag: GameEntry focused } ? focused.Id : null;
        RefreshCodingApps();
        ShowHome();
        ShowLibrary();
        if (_selected is not null)
        {
            _selected = _games.FirstOrDefault(game => game.Id == _selected.Id) ?? _selected;
            UpdateDetails();
        }
        if (focusedId is not null && _screen is Screen.Home or Screen.Library)
        {
            _returnFocusId = focusedId;
            DispatcherQueue.TryEnqueue(RestoreFocus);
        }
    }

    /// <param name="source">The tile or art the game was played from; the launch card grows out of it.</param>
    private async Task LaunchAsync(GameEntry? game, FrameworkElement? source = null)
    {
        if (game is null || _launching)
            return;
        long now = Environment.TickCount64;
        if (_lastLaunchAttempt != long.MinValue && now - _lastLaunchAttempt < 1500)
            return;
        _lastLaunchAttempt = now;
        _launching = true;
        PlayMenuSound(MenuCue.Confirm);
        Status.Text = $"Opening {game.Title}…";
        ShowLaunch(game, source);
        GameLaunchOutcome outcome;
        Process? manualProcess;
        bool acquiredHdr = false;
        bool maximize = game.IsApp && XboxMode.IsActive() == true;
        try
        {
            if (!game.IsApp)
                acquiredHdr = await EnterGameHdrAsync();
            if (_closed)
                return;
            if (acquiredHdr)
                _gameCheck?.Start();
            (outcome, manualProcess) = await Task.Run(() => GameLaunch.StartAsync(game, maximize));
        }
        catch (Exception error) when (IsLocalError(error))
        {
            if (!_closed)
            {
                Status.Text = $"Could not start {game.Title}. {error.Message}";
                DiagnosticsLog.Append(Path.Combine(_window.DataDirectory, "activation.log"),
                    $"{DateTimeOffset.UtcNow:O} launch source={game.Source} result=Failed hresult=0x{error.HResult:X8}");
                _lastLaunchAttempt = long.MinValue;
                HideLaunch(animate: true);
                if (acquiredHdr)
                    await LeaveGameHdrAsync();
            }
            return;
        }
        finally
        {
            _launching = false;
        }
        if (_closed)
        {
            manualProcess?.Dispose();
            return;
        }
        string message = outcome == GameLaunchOutcome.WindowObserved ? $"Window opened for {game.Title}" : $"Launch request accepted for {game.Title}";
        DiagnosticsLog.Append(Path.Combine(_window.DataDirectory, "activation.log"),
            $"{DateTimeOffset.UtcNow:O} launch source={game.Source} result={outcome}");
        // The overlay recognizes this game when its window takes the foreground. Apps are not sessions: the Xbox
        // button over them opens the switcher instead.
        if (!game.IsApp)
            StartSession(game, manualProcess);
        try
        {
            if (_store is { } store)
                await UpdateGamesAsync(store, () => store.RecordLaunch(game.Id, DateTimeOffset.UtcNow));
            Status.Text = message;
        }
        catch (SqliteException)
        {
            Status.Text = $"{message}. Recent history could not be saved.";
        }
    }

    private async void AddFileClicked(object sender, RoutedEventArgs args)
    {
        if (_store is not { } store || _picking)
            return;
        _picking = true;
        try
        {
            var picker = new FileOpenPicker { SuggestedStartLocation = PickerLocationId.ComputerFolder };
            picker.FileTypeFilter.Add(".exe");
            picker.FileTypeFilter.Add(".lnk");
            InitializeWithWindow.Initialize(picker, WindowNative.GetWindowHandle(_window));
            var file = await picker.PickSingleFileAsync();
            if (file is null)
                return;
            string path = Path.GetFullPath(file.Path);
            if (!GameEntry.IsValidTarget(GameSource.Manual, path))
                throw new InvalidOperationException("Choose a local executable or Windows shortcut.");
            string id;
            bool asApp = _filter == LibraryFilter.Apps;
            if (asApp)
            {
                // In the Apps view, a program or shortcut joins the Apps shelf (T3 Code, an editor, a browser).
                var app = await ProductivityLibrary.PrepareUserAppAsync(Path.GetFileNameWithoutExtension(path), path, AppIconDirectory);
                id = app.Id;
                await UpdateGamesAsync(store, () => store.AddPinnedGame(app));
            }
            else
            {
                id = $"manual:{path.ToUpperInvariant()}";
                await UpdateGamesAsync(store, () => store.ApplyScan(GameSource.Manual,
                    (GameEntry[])[new GameEntry(id, Path.GetFileNameWithoutExtension(path), GameSource.Manual, path)], false));
                ShowAllGames();
            }
            _returnFocusId = id;
            Navigate(Screen.Library);
            Status.Text = $"{Path.GetFileNameWithoutExtension(path)} added";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not add the file. {error.Message}";
        }
        finally
        {
            _picking = false;
        }
    }

    private async void AddWindowsClicked(object sender, RoutedEventArgs args)
    {
        if (_store is null || _picking)
            return;
        _picking = true;
        _pickingApps = _filter == LibraryFilter.Apps;
        WindowsPicker.ItemsSource = null;
        PickerTitle.Text = _pickingApps ? "Add an app" : "Add an installed app";
        Navigate(Screen.Picker);
        Status.Text = "Finding installed Windows apps…";
        try
        {
            var scan = await Task.Run(() => WindowsGameLibrary.ScanAsync(ArtworkDirectory, allApps: true));
            if (_screen != Screen.Picker)
                return;
            IEnumerable<GameEntry> choices = scan.Games;
            if (_pickingApps)
            {
                // Apps can be anything in the Start menu (T3 Code, VS Code) as well as Store apps.
                var shortcuts = await Task.Run(ProductivityLibrary.ListShortcuts);
                if (_screen != Screen.Picker)
                    return;
                choices = shortcuts.Concat(scan.Games.Select(game => game with { Id = ProductivityLibrary.UserId(game.Target), Source = GameSource.App }))
                    .GroupBy(game => game.Title, StringComparer.CurrentCultureIgnoreCase).Select(group => group.First())
                    .OrderBy(game => game.Title, StringComparer.CurrentCultureIgnoreCase);
            }
            var tiles = choices.Select(game => new Tile(game, GridTileStyle)).ToArray();
            WindowsPicker.ItemsSource = tiles;
            Status.Text = tiles.Length == 0 ? "No eligible apps found" : _pickingApps ? "Choose an app to add" : "Choose the installed title to add";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not list installed apps. {error.Message}";
        }
        finally
        {
            _picking = false;
        }
    }

    private async void WindowsAppClicked(object sender, RoutedEventArgs args)
    {
        if (_store is not { } store || sender is not Button { Tag: GameEntry picked })
            return;
        try
        {
            var game = picked.IsApp ? await ProductivityLibrary.PrepareUserAppAsync(picked.Title, picked.Target, AppIconDirectory) : picked;
            await UpdateGamesAsync(store, () => store.AddPinnedGame(game));
            if (game.IsApp)
                SetFilter(LibraryFilter.Apps);
            else
                ShowAllGames();
            _returnFocusId = game.Id;
            Navigate(Screen.Library);
            Status.Text = $"{game.Title} added";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not add {picked.Title}. {error.Message}";
        }
    }

    private void ShowAllGames()
    {
        Search.Text = string.Empty;
        SetFilter(LibraryFilter.All);
    }

    private async void FavoriteClicked(object sender, RoutedEventArgs args)
    {
        if (_selected is { } game)
            await ToggleFavoriteAsync(game);
    }

    private async Task ToggleFavoriteAsync(GameEntry game)
    {
        if (_store is not { } store)
            return;
        PlayMenuSound(MenuCue.Confirm);
        try
        {
            await UpdateGamesAsync(store, () => store.SetFavorite(game.Id, !game.IsFavorite));
            if (_screen == Screen.Details)
                Helios_Launcher.Graphics.Motion.Pop(FavoriteGlyph);
            Status.Text = game.IsFavorite ? $"{game.Title} removed from favorites" : $"{game.Title} added to favorites";
        }
        catch (SqliteException error)
        {
            Status.Text = $"Could not save favorites. {error.Message}";
        }
    }

    private async void RemoveClicked(object sender, RoutedEventArgs args)
    {
        if (_selected is not { } game || _store is not { } store || (!game.IsPinned && game.Source != GameSource.Manual))
            return;
        try
        {
            await UpdateGamesAsync(store, () => store.RemoveGame(game.Id));
            _selected = null;
            Navigate(_returnScreen);
            Status.Text = $"{game.Title} removed from the library";
        }
        catch (SqliteException error)
        {
            Status.Text = $"Could not remove {game.Title}. {error.Message}";
        }
    }

    private static bool IsLocalError(Exception error) =>
        error is IOException or UnauthorizedAccessException or ArgumentException or InvalidOperationException
            or Win32Exception or COMException or SqliteException or System.Security.SecurityException;

    private async void RefreshClicked(object sender, RoutedEventArgs args) => await RefreshLibraryAsync();
    private async void PlayClicked(object sender, RoutedEventArgs args) =>
        await LaunchAsync(_selected, DetailsArtFrame.Visibility == Visibility.Visible ? DetailsArtFrame : null);
    private async void HeroClicked(object sender, RoutedEventArgs args)
    {
        if (ShellPlayHome)
            await RunPlayActionAsync();
        else if (_featured is { } game)
            await LaunchAsync(game, RealizedTile(game.Id));
        else
            Navigate(Screen.Library, MenuCue.Switch);
    }
}
