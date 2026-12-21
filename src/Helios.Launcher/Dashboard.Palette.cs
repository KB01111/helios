using System.Diagnostics;
using System.Numerics;
using Helios.Library;
using Helios.Plugin.Client;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace Helios_Launcher;

/// <summary>
/// The command palette: one keyboard-first entry point to apps, games, workspaces, Helios commands, settings, plugin
/// commands, files and math. Every source is in memory or bounded, so it opens immediately; plugin commands come
/// from a cache that refreshes in the background.
/// </summary>
public sealed partial class Dashboard
{
    private PaletteSearch? _paletteSearch;
    private CancellationTokenSource? _paletteQuery;
    private IReadOnlyDictionary<string, CommandUse> _commandHistory = new Dictionary<string, CommandUse>();
    private IReadOnlyList<PaletteItem> _pluginCommands = [];
    private UIElement? _paletteReturnFocus;
    private bool _paletteClosing;
    private long _paletteOpenedAt;

    private bool PaletteOpen => PaletteLayer.Visibility == Visibility.Visible && !_paletteClosing;

    private void InitializePalette()
    {
        _paletteSearch = new PaletteSearch(
            (IPaletteProvider[])[
                new ListProvider("Helios", HeliosCommands),
                new ListProvider("Library", LibraryItems),
                new ListProvider("Workspaces", () => _workspaces.Select(workspace => new PaletteItem(
                    "workspace:" + workspace.Id, workspace.Name, workspace.ProjectRoot is null ? "Workspace" : "Project",
                    PaletteCategory.Workspace, workspace.Icon, workspace.ProjectRoot is { } root
                        ? (string[])["workspace", "project", Path.GetFileName(root)] : (string[])["workspace"], Rank: 5)).ToArray()),
                new ListProvider("Plugins", () => _pluginCommands),
                new CalculatorProvider(),
                new PathProvider(),
            ],
            () => _commandHistory)
        {
            ProviderFailed = (name, error) => Debug.WriteLine($"Palette provider {name} failed: {error?.Message ?? "deadline"}"),
        };
    }

    private void PaletteShortcutInvoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        if (PaletteOpen)
            ClosePalette(animate: true);
        else if (!PowerMenuOpen && _homeMenu is null && !IntroShowing)
            OpenPalette();
    }

    private void OpenPalette()
    {
        _paletteReturnFocus = FocusManager.GetFocusedElement(XamlRoot) as UIElement;
        _paletteClosing = false;
        _paletteOpenedAt = Stopwatch.GetTimestamp();
        PaletteLayer.Visibility = Visibility.Visible;
        RecedeDesktop(true);
        PaletteQuery.Text = string.Empty;
        PlayMenuSound(MenuCue.Open);
        Motion.Enter(PaletteLayer, Vector3.Zero, 160);
        if (AnimationsEnabled)
            Motion.Enter(PaletteCard, new Vector3(0, -6, 0), 160, fromOpacity: .5f);
        PaletteQuery.Focus(FocusState.Programmatic);
        _ = RunPaletteSearchAsync(string.Empty);
        if (_lifecycle.Policy.AllowPlugins)
            _ = RefreshPluginCommandsAsync();
    }

    private void ClosePalette(bool animate)
    {
        if (PaletteLayer.Visibility != Visibility.Visible || _paletteClosing)
            return;
        _paletteQuery?.Cancel();
        RecedeDesktop(ControlCenterOpen);
        bool animated = animate && AnimationsEnabled;
        void Done()
        {
            // Reopened while it slid away (OpenPalette clears the flag): the new palette must stay.
            if (animated && !_paletteClosing)
                return;
            _paletteClosing = false;
            PaletteLayer.Visibility = Visibility.Collapsed;
            PaletteList.ItemsSource = null;
        }
        if (animated)
        {
            _paletteClosing = true;
            Motion.Exit(PaletteCard, new Vector3(0, -4, 0), 120, () => { });
            Motion.Exit(PaletteLayer, Vector3.Zero, 130, Done);
        }
        else
        {
            Done();
        }
        if (_paletteReturnFocus is Control control && control.XamlRoot is not null)
            control.Focus(FocusState.Programmatic);
        _paletteReturnFocus = null;
    }

    private void PaletteLayerTapped(object sender, TappedRoutedEventArgs args) => ClosePalette(animate: true);

    private void PaletteCardTapped(object sender, TappedRoutedEventArgs args) => args.Handled = true;

    private void PaletteQueryChanged(object sender, TextChangedEventArgs args) => _ = RunPaletteSearchAsync(PaletteQuery.Text);

    private async Task RunPaletteSearchAsync(string query)
    {
        if (_paletteSearch is null)
            return;
        _paletteQuery?.Cancel();
        var cancellation = _paletteQuery = new CancellationTokenSource();
        try
        {
            var results = await _paletteSearch.SearchAsync(query, 12, cancellation.Token);
            if (cancellation.IsCancellationRequested || !PaletteOpen)
                return;
            PaletteList.ItemsSource = results.Select(result => new PaletteRow(result.Item)).ToArray();
            if (results.Count > 0)
                PaletteList.SelectedIndex = 0;
            if (_paletteOpenedAt != 0)
            {
                // Time from the shortcut to the first results, for the performance target (under 100 ms).
                var elapsed = Stopwatch.GetElapsedTime(_paletteOpenedAt);
                _paletteOpenedAt = 0;
                Debug.WriteLine($"Command palette first results in {elapsed.TotalMilliseconds:F1} ms");
            }
        }
        catch (OperationCanceledException)
        {
        }
    }

    /// <summary>Keys while the palette is open. Typing goes to the search box; these steer the list.</summary>
    private bool HandlePaletteKey(VirtualKey key)
    {
        switch (key)
        {
            case VirtualKey.Escape:
                ClosePalette(animate: true);
                PlayMenuSound(MenuCue.Back);
                return true;
            case VirtualKey.Down:
            case VirtualKey.Up:
                MovePaletteSelection(key == VirtualKey.Down ? 1 : -1);
                return true;
            case VirtualKey.Enter:
                if (PaletteList.SelectedItem is PaletteRow row)
                    _ = ExecutePaletteAsync(row.Item);
                return true;
            default:
                return false;
        }
    }

    private void MovePaletteSelection(int step)
    {
        int count = PaletteList.Items.Count;
        if (count == 0)
            return;
        PaletteList.SelectedIndex = (Math.Max(0, PaletteList.SelectedIndex) + step + count) % count;
        PaletteList.ScrollIntoView(PaletteList.SelectedItem);
        PlayMenuSound(MenuCue.Move);
    }

    private void PaletteItemClicked(object sender, ItemClickEventArgs args)
    {
        if (args.ClickedItem is PaletteRow row)
            _ = ExecutePaletteAsync(row.Item);
    }

    private async Task ExecutePaletteAsync(PaletteItem item)
    {
        ClosePalette(animate: true);
        PlayMenuSound(MenuCue.Confirm);
        var now = DateTimeOffset.UtcNow;
        if (item.Category is not (PaletteCategory.Calculator or PaletteCategory.File))
        {
            var history = new Dictionary<string, CommandUse>(_commandHistory, StringComparer.Ordinal);
            history[item.Id] = new CommandUse((history.GetValueOrDefault(item.Id)?.Uses ?? 0) + 1, now);
            _commandHistory = history;
            if (_store is { } store)
                _ = Task.Run(() => store.RecordCommand(item.Id, now));
        }
        try
        {
            switch (item.Id)
            {
                case var id when id.StartsWith("workspace:", StringComparison.Ordinal):
                    string workspaceId = id["workspace:".Length..];
                    if (_workspaces.Any(workspace => workspace.Id == workspaceId && workspace.ProjectRoot is not null))
                        SelectWorkspaceHome(workspaceId);
                    else
                        await OpenWorkspaceAsync(workspaceId);
                    break;
                case var id when id.StartsWith("calc:", StringComparison.Ordinal):
                    var package = new DataPackage();
                    package.SetText(id["calc:".Length..]);
                    Clipboard.SetContent(package);
                    Status.Text = $"Copied {id["calc:".Length..]}";
                    break;
                case var id when id.StartsWith("path:", StringComparison.Ordinal):
                    GameLaunch.Open(id["path:".Length..]);
                    break;
                case var id when _games.FirstOrDefault(game => game.Id == id) is { } game:
                    await LaunchAsync(game);
                    break;
                default:
                    await RunCommandAsync(item.Id);
                    break;
            }
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not run {item.Title}. {error.Message}";
        }
    }

    private IReadOnlyList<PaletteItem> LibraryItems() =>
        _games.Where(game => game.IsAvailable).Select(game => new PaletteItem(
            game.Id, game.Title, Tile.SourceLabel(game.Source), game.IsApp ? PaletteCategory.App : PaletteCategory.Game,
            game.IsApp ? "" : "", game.IsFavorite ? (string[])["favorite"] : null, Rank: game.IsApp ? 2 : 0)).ToArray();

    /// <summary>Built-in commands. Ones that do not apply right now (Return to Windows outside Helios mode) are left out.</summary>
    private IReadOnlyList<PaletteItem> HeliosCommands()
    {
        var commands = new List<PaletteItem>
        {
            Command("helios.home", "Go to Home", "", "start", "dashboard"),
            Command("helios.gaming", "Open the Gaming Center", "", "games", "library", "steam", "xbox", "play"),
            Command("helios.apps", "Manage apps", "", "add", "shelf"),
            Command("helios.coding", "Open default coding app", "\uE943", "t3 code", "development", "editor"),
            Command("helios.switcher", "Switch apps", "", "alt tab", "windows", "task"),
            Command("helios.refresh", "Refresh the library", "", "rescan", "scan"),
            Command("helios.power", "Power options", "", "sleep", "shut down", "sign out"),
            Command("helios.restart", "Restart the PC…", "", "reboot"),
            Command("helios.workspace.new", "New workspace", "", "create", "workspace"),
            Command("helios.workspaces.export", "Export workspaces…", "", "backup", "workspace"),
            Command("helios.workspaces.import", "Import workspaces…", "", "restore", "workspace"),
            Command("helios.home.work", _shellHome ? "Go to Work" : "Home: desktop", "", "productivity", "focus", "projects"),
            Command("helios.home.play", _shellHome ? "Go to Play" : "Home: lead with games", "", "console", "hero"),
            Command("helios.explorer", "Open File Explorer", "\uE8B7", "files", "folders"),
            Command("helios.framerate", "Show or hide the frame rate", "", "fps", "performance"),
            Command("helios.core.restart", "Restart Helios Core", "", "plugins", "backend"),
        };
        commands.Add(Command("helios.tiling.toggle", _preferences.Tiling ? "Turn off window tiling" : "Turn on window tiling", "",
            "tile", "tiling", "snap", "windows", "hyprland", "niri"));
        commands.Add(Command("helios.tiling.retile", "Tile open windows again", "", "tile", "snap", "arrange", "windows"));
        foreach (var layout in Enum.GetValues<TilingLayout>())
            commands.Add(Command($"helios.tiling.{layout.ToString().ToLowerInvariant()}", $"Tiling layout: {TilingPolicy.Label(layout)}", "",
                "tile", "tiling", "layout", "dwindle", "master", "columns", "scrolling"));
        foreach (var style in Enum.GetValues<SwitcherStyle>())
            commands.Add(Command($"helios.switcher.{style.ToString().ToLowerInvariant()}", $"Switcher style: {TilingPolicy.Label(style)}", "",
                "alt tab", "switcher", "ring", "frames", "overview"));
        commands.Add(Command("helios.welcome", "Welcome tour", "\uE897", "tour", "keys", "shortcuts", "help", "bar style", "onboarding"));
        commands.Add(Command("helios.quick-controls", "Control Center", "", "quick settings", "audio", "volume", "wi-fi", "bluetooth", "display", "power"));
        // Pinned projects live on the full-screen shell's Work view (Xbox mode, or Helios full screen on the desktop).
        if (_shellHome && _shellProjectsLoaded)
            commands.Add(Command("helios.project.pin", "Pin project", "", "folder", "project", "workspace"));
        if (InHeliosMode)
            commands.Add(Command("helios.desktop", "Return to Windows", "", "exit", "leave", "desktop", "xbox mode", "helios mode"));
        else
            commands.Add(Command("helios.xbox", "Enter Helios Gaming Mode", "", "xbox mode", "helios mode", "shell", "full screen experience", "console"));
        if (!InHeliosMode)
            commands.Add(Command("helios.fullscreen", "Toggle full screen", "", "window", "f11"));
        commands.Add(Command("helios.shell.window",
            _preferences.ShellInWindow ? "Use the classic Home in a window" : "Use the Helios desktop in a window", "\uE7F4",
            "skin", "shell", "desktop", "dock", "window", "classic"));
        foreach (var (page, glyph, label) in SettingsCategories)
            commands.Add(new PaletteItem($"helios.settings.{page.ToString().ToLowerInvariant()}", $"Settings: {label}", null,
                PaletteCategory.Setting, glyph, page == SettingsPage.XboxMode
                    ? (string[])["settings", "preferences", label.ToLowerInvariant(), "xbox mode"]
                    : (string[])["settings", "preferences", label.ToLowerInvariant()]));
        foreach (var preset in ConsoleTheme.Presets)
            commands.Add(new PaletteItem($"helios.theme.{preset.Name.ToLowerInvariant()}", $"Theme: {preset.Name}", null,
                PaletteCategory.Setting, "", (string[])["theme", "appearance", "color"]));
        if (_media?.Current is { } media)
        {
            commands.Add(new PaletteItem("helios.media.toggle", media.IsPlaying ? $"Pause {media.Title}" : $"Play {media.Title}",
                MediaSessions.DisplayName(media.SourceApp), PaletteCategory.Media, media.IsPlaying ? "" : "", (string[])["music", "media", "pause", "play"], Rank: 3));
            if (media.CanNext)
                commands.Add(new PaletteItem("helios.media.next", "Next track", null, PaletteCategory.Media, "", (string[])["music", "skip", "media"]));
            if (media.CanPrevious)
                commands.Add(new PaletteItem("helios.media.previous", "Previous track", null, PaletteCategory.Media, "", (string[])["music", "back", "media"]));
        }
        return commands;

        static PaletteItem Command(string id, string title, string glyph, params string[] keywords) =>
            new(id, title, null, PaletteCategory.Command, glyph, keywords);
    }

    /// <summary>Runs a Helios or plugin command id. Shared by the palette and workspace command items.</summary>
    private async Task RunCommandAsync(string id)
    {
        if (PaletteIds.TryParsePlugin(id, out string plugin, out string command))
        {
            await InvokePluginAsync(plugin, command);
            return;
        }
        if (id.StartsWith("helios.settings.", StringComparison.Ordinal)
            && Enum.TryParse<SettingsPage>(id["helios.settings.".Length..], ignoreCase: true, out var page))
        {
            OpenSettingsPage(page);
            return;
        }
        if (id.StartsWith("helios.theme.", StringComparison.Ordinal)
            && ConsoleTheme.Presets.FirstOrDefault(preset => preset.Name.Equals(id["helios.theme.".Length..], StringComparison.OrdinalIgnoreCase)) is { } theme)
        {
            ApplyTheme(theme with { ShowHints = _theme.ShowHints, ShowClock = _theme.ShowClock }, persist: true);
            return;
        }
        switch (id)
        {
            case "helios.home": RestoreRequestedHome(); Navigate(Screen.Home, MenuCue.Switch); break;
            case "helios.gaming": ShowAllGames(); Navigate(Screen.Library, MenuCue.Switch); break;
            case "helios.apps": ManageAppsClicked(this, new RoutedEventArgs()); break;
            case "helios.coding": await OpenCodingAppAsync(); break;
            case "helios.switcher": OpenSwitcher(controller: false); break;
            case "helios.refresh": await RefreshLibraryAsync(); break;
            case "helios.power": OpenPowerMenu(fromClose: false); break;
            case "helios.welcome": StartWelcome(); break;
            case "helios.restart":
                OpenPowerMenu(fromClose: false);
                Confirm("Restart now?", PowerAction.Restart, "Restart", "Restarting…");
                break;
            case "helios.desktop": ReturnToDesktop(); break;
            case "helios.xbox": await EnterHeliosModeAsync(); break;
            case "helios.fullscreen": ApplyFullScreen(!_window.IsFullScreen); break;
            case "helios.shell.window": ApplyPreferences(_preferences with { ShellInWindow = !_preferences.ShellInWindow }, persist: true); break;
            case "helios.framerate": _frameRate.Toggle(); break;
            case "helios.workspace.new": Navigate(Screen.Home, MenuCue.Switch); _ = NewWorkspaceAsync(); break;
            case "helios.workspaces.export": await ExportWorkspacesAsync(); break;
            case "helios.workspaces.import": await ImportWorkspacesAsync(); break;
            case "helios.home.work": ApplyHomeCommand(HomeFocus.Work); break;
            case "helios.home.play": ApplyHomeCommand(HomeFocus.Play); break;
            case "helios.explorer": OpenFileExplorer(); break;
            case "helios.quick-controls": OpenControlCenter(); break;
            case "helios.project.pin" when _shellHome:
                ShowShellHome(HomeFocus.Work);
                await SetProjectFolderAsync();
                break;
            case "helios.core.restart": await RestartCoreAsync(); break;
            case "helios.tiling.toggle": ApplyPreferences(_preferences with { Tiling = !_preferences.Tiling }, persist: true); break;
            case "helios.tiling.retile": Retile(); break;
            case "helios.tiling.dwindle": ApplyPreferences(_preferences with { Layout = TilingLayout.Dwindle }, persist: true); break;
            case "helios.tiling.master": ApplyPreferences(_preferences with { Layout = TilingLayout.Master }, persist: true); break;
            case "helios.tiling.columns": ApplyPreferences(_preferences with { Layout = TilingLayout.Columns }, persist: true); break;
            case "helios.switcher.ring": ApplyPreferences(_preferences with { Switcher = SwitcherStyle.Ring }, persist: true); break;
            case "helios.switcher.frames": ApplyPreferences(_preferences with { Switcher = SwitcherStyle.Frames }, persist: true); break;
            case "helios.media.toggle": await MediaToggleAsync(); break;
            case "helios.media.next": if (_media is { } next) await next.NextAsync(); break;
            case "helios.media.previous": if (_media is { } previous) await previous.PreviousAsync(); break;
            default: Status.Text = $"Unknown command {id}."; break;
        }
    }

    /// <summary>Starts Helios Core if needed (the user asked for a plugin feature) and caches plugin commands.</summary>
    private async Task RefreshPluginCommandsAsync()
    {
        if (_core is not { } core || core.Status == CoreStatus.Unavailable)
            return;
        try
        {
            var commands = await core.ListCommandsAsync();
            _pluginCommands = commands.Select(command => new PaletteItem(
                PaletteIds.Plugin(command.Plugin, command.Id), command.Title, PluginName(command.Plugin),
                PaletteCategory.Plugin, "", command.Keywords)).ToArray();
            if (PaletteOpen)
                _ = RunPaletteSearchAsync(PaletteQuery.Text);
        }
        catch (Exception error) when (error is CoreException or CoreUnavailableException or OperationCanceledException)
        {
            Debug.WriteLine($"Plugin commands unavailable: {error.Message}");
        }
    }

    private static string PluginName(string id) => id switch
    {
        "helios.focus" => "Helios Focus",
        _ => id,
    };

    private async Task InvokePluginAsync(string plugin, string command)
    {
        if (_core is not { } core)
            return;
        if (!_lifecycle.Policy.AllowPlugins)
        {
            Status.Text = _lifecycle.Recovery ? "Plugins are off in safe mode after an unexpected exit." : "Plugins are paused right now.";
            return;
        }
        try
        {
            Status.Text = await core.InvokeAsync(plugin, command);
            await RefreshPluginWidgetsAsync(startCore: true);
        }
        catch (CoreException error)
        {
            Status.Text = error.Message;
        }
        catch (CoreUnavailableException error)
        {
            Status.Text = $"Plugins are unavailable. {error.Message}";
        }
    }
}
