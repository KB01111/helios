using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.Storage;
using Windows.Storage.Pickers;
using WinRT.Interop;

namespace Helios_Launcher;

/// <summary>
/// Workspaces: named groups of apps, folders, sites and commands. Selecting one filters the Apps shelf to its apps
/// and shows its shortcuts; opening one also starts the items marked to launch (never everything). In Xbox mode a
/// workspace is a logical group of full-screen apps, not a window layout.
/// </summary>
public sealed partial class Dashboard
{
    private const string ActiveWorkspaceSetting = "activeWorkspace";
    private IReadOnlyList<Workspace> _workspaces = [];
    private string? _activeWorkspaceId;
    private GraphicsQuality? _userQuality;

    private Workspace? ActiveWorkspace => _workspaces.FirstOrDefault(workspace => workspace.Id == _activeWorkspaceId);

    private void InitializeWorkspaces() => ApplyHomeFocus();

    private async Task LoadWorkspacesAsync(LibraryStore store)
    {
        try
        {
            var (workspaces, active) = await Task.Run(() => (store.ReadOrSeedWorkspaces(), store.GetSetting(ActiveWorkspaceSetting)));
            if (_closed)
                return;
            _workspaces = workspaces;
            _activeWorkspaceId = workspaces.Any(workspace => workspace.Id == active) ? active : null;
            _commandHistory = await Task.Run(store.ReadCommandHistory);
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not load workspaces. {error.Message}";
        }
        RenderWorkspaces();
        ShowApps();
        ApplyWorkspaceGraphics();
    }

    // ---- Home focus ----

    /// <summary>Work leads with workspaces and apps; Play is the original console home with the game hero.</summary>
    private void ApplyHomeFocus()
    {
        bool work = EffectiveHome == HomeFocus.Work;
        ProjectsPanel.Visibility = Visible(XboxWorkHome);
        WorkspacesRow.Visibility = Visible(work && (XboxWorkHome || _workspaces.Count > 0));
        ApplyHeroVisibility();
        UIElement[] order = work
            ? [WorkspacesRow, AppsRow, HeroArea, ShelfRow, FavoritesRow]
            : [WorkspacesRow, HeroArea, ShelfRow, AppsRow, FavoritesRow];
        for (int i = 0; i < order.Length; i++)
        {
            int current = HomePane.Children.IndexOf(order[i]);
            if (current != i)
            {
                HomePane.Children.RemoveAt(current);
                HomePane.Children.Insert(i, order[i]);
            }
        }
        ShowApps();
        ShelfRow.Visibility = Visible(!XboxWorkHome && Shelf.ItemsSource is Tile[] { Length: > 0 });
        FavoritesRow.Visibility = Visible(!XboxWorkHome && Favorites.ItemsSource is Tile[] { Length: > 0 });
        ApplyLayoutMetrics();
    }

    // ---- Pills ----

    private void RenderWorkspaces()
    {
        WorkspacePills.Children.Clear();
        WorkspacePills.Children.Add(WorkspacePill(null, "", "All apps"));
        foreach (var workspace in _workspaces.Where(workspace => !_xboxHomeActive || workspace.ProjectRoot is null))
            WorkspacePills.Children.Add(WorkspacePill(workspace.Id, workspace.Icon, workspace.Name));
        var add = new Button
        {
            Content = new FontIcon { Glyph = "", FontSize = 13 },
            Style = AppResources.Get<Style>("HeliosPill"),
            Padding = new Thickness(14, 9, 14, 9),
        };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(add, "New workspace");
        ToolTipService.SetToolTip(add, "New workspace");
        add.Click += (_, _) => NewWorkspace();
        WorkspacePills.Children.Add(add);
        WorkspacesRow.Visibility = Visible(EffectiveHome == HomeFocus.Work);
        PinProjectButton.IsEnabled = _store is not null;
        RenderProjects();
        RenderWorkspaceShortcuts();
        RenderActiveWorkspaceStatus();
        if (AnimationsEnabled && _screen == Screen.Home)
            Motion.Stagger(WorkspacePills.Children, new Vector3(0, 8, 0), stepMs: 26, durationMs: 360, limit: 12);
    }

    private Button WorkspacePill(string? id, string glyph, string name)
    {
        var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        content.Children.Add(new FontIcon { Glyph = glyph, FontSize = 14 });
        content.Children.Add(new TextBlock { Text = name });
        var pill = new Button
        {
            Content = content,
            Style = AppResources.Get<Style>("HeliosPill"),
            Padding = new Thickness(16, 9, 16, 9),
            Tag = id,
        };
        bool selected = id == _activeWorkspaceId;
        StyleChip(pill, selected);
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(pill, selected ? $"{name} workspace, selected" : $"{name} workspace");
        pill.Click += (_, _) => SelectWorkspace(id, fromInput: true);
        if (id is not null)
            pill.ContextRequested += WorkspaceContextRequested;
        return pill;
    }

    private void SelectWorkspace(string? id, bool fromInput)
    {
        if (id == _activeWorkspaceId)
            return;
        _activeWorkspaceId = id;
        if (fromInput)
            PlayMenuSound(MenuCue.Switch);
        foreach (var pill in WorkspacePills.Children.OfType<Button>().Concat(ProjectPills.Children.OfType<Button>()))
        {
            if (pill.Content is StackPanel { Children: [_, TextBlock label] })
            {
                bool selected = (string?)pill.Tag == id;
                StyleChip(pill, selected);
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(pill,
                    selected ? $"{label.Text} workspace, selected" : $"{label.Text} workspace");
            }
        }
        RenderProjectSelection();
        RenderWorkspaceShortcuts();
        RenderActiveWorkspaceStatus();
        ShowApps();
        ApplyWorkspaceGraphics();
        if (AnimationsEnabled)
            StaggerTiles(Screen.Home, 0);
        if (_store is { } store)
            _ = SaveSettingAsync(store, ActiveWorkspaceSetting, id ?? string.Empty, "workspace");
        if (ActiveWorkspace?.Items.Any(item => item.Kind == WorkspaceItemKind.Command && item.Target.StartsWith(PaletteIds.PluginPrefix, StringComparison.Ordinal)) == true)
            _ = RefreshPluginWidgetsAsync(startCore: true);
    }

    /// <summary>Selects a workspace and starts the items marked to launch with it.</summary>
    private async Task OpenWorkspaceAsync(string id)
    {
        SelectWorkspaceHome(id);
        if (ActiveWorkspace is not { } workspace || workspace.Id != id)
            return;
        foreach (var item in workspace.LaunchItems)
            await RunWorkspaceItemAsync(item);
    }

    private void SelectWorkspaceHome(string id)
    {
        if (!_workspaces.Any(workspace => workspace.Id == id))
            return;
        if (_xboxHomeActive && (_screen != Screen.Home || !XboxWorkHome))
            ShowXboxHome(HomeFocus.Work);
        else if (_screen != Screen.Home)
            Navigate(Screen.Home, MenuCue.Switch);
        SelectWorkspace(id, fromInput: true);
    }

    /// <summary>The Apps shelf content: every app, or the active workspace's installed apps in its order.</summary>
    private IReadOnlyList<GameEntry> WorkspaceApps()
    {
        if (EffectiveHome != HomeFocus.Work || ActiveWorkspace is not { } workspace)
            return LibraryViews.Apps(_games);
        var byId = _games.Where(game => game.IsAvailable).ToDictionary(game => game.Id, StringComparer.Ordinal);
        return workspace.Items
            .Where(item => item.Kind == WorkspaceItemKind.App)
            .Select(item => byId.GetValueOrDefault(item.Target))
            .OfType<GameEntry>()
            .ToArray();
    }

    private void RenderWorkspaceShortcuts()
    {
        WorkspaceShortcuts.Children.Clear();
        var workspace = ActiveWorkspace;
        foreach (var item in workspace?.Items.Where(item => item.Kind != WorkspaceItemKind.App) ?? [])
        {
            var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            content.Children.Add(new FontIcon { Glyph = item.Kind switch
            {
                WorkspaceItemKind.Folder => "",
                WorkspaceItemKind.Website => "",
                _ => "",
            }, FontSize = 13 });
            content.Children.Add(new TextBlock { Text = item.Title });
            var button = new Button { Content = content, Style = AppResources.Get<Style>("HeliosPill"), Tag = item };
            ToolTipService.SetToolTip(button, item.Target);
            button.Click += async (_, _) => await RunWorkspaceItemAsync(item);
            button.ContextRequested += (sender, args) =>
            {
                var menu = new MenuFlyout();
                var remove = new MenuFlyoutItem { Text = $"Remove from {workspace!.Name}" };
                remove.Click += (_, _) => UpdateWorkspace(workspace.Id, current => current with { Items = current.Items.Where(other => other != item).ToArray() });
                menu.Items.Add(remove);
                menu.ShowAt((FrameworkElement)sender);
                args.Handled = true;
            };
            WorkspaceShortcuts.Children.Add(button);
        }
        WorkspaceShortcuts.Visibility = Visible(WorkspaceShortcuts.Children.Count > 0);
        AppsTitle.Text = workspace?.Name ?? "Apps";
    }

    private async Task RunWorkspaceItemAsync(WorkspaceItem item)
    {
        try
        {
            switch (item.Kind)
            {
                case WorkspaceItemKind.App when _games.FirstOrDefault(game => game.Id == item.Target) is { } app:
                    await LaunchAsync(app);
                    break;
                case WorkspaceItemKind.Folder when Directory.Exists(item.Target):
                    GameLaunch.Open("explorer.exe", null, $"\"{item.Target}\"");
                    break;
                case WorkspaceItemKind.Folder:
                    Status.Text = $"{item.Target} is not available.";
                    break;
                case WorkspaceItemKind.Website:
                    await global::Windows.System.Launcher.LaunchUriAsync(new Uri(item.Target));
                    break;
                case WorkspaceItemKind.Command:
                    await RunCommandAsync(item.Target);
                    break;
            }
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not open {item.Title}. {error.Message}";
        }
    }

    /// <summary>A workspace's graphics profile applies while it is selected; the Settings choice comes back after.</summary>
    private void ApplyWorkspaceGraphics()
    {
        _userQuality ??= _graphics.Quality;
        var target = (EffectiveHome == HomeFocus.Work ? ActiveWorkspace?.Graphics : null) ?? _userQuality.Value;
        if (_graphics.Quality == target)
            return;
        _graphics.SetQuality(target);
        RenderQuality();
    }

    // ---- Management ----

    private void WorkspaceContextRequested(UIElement sender, ContextRequestedEventArgs args)
    {
        if (sender is not Button { Tag: string id } pill || _workspaces.FirstOrDefault(w => w.Id == id) is not { } workspace)
            return;
        args.Handled = true;
        int index = _workspaces.ToList().IndexOf(workspace);
        var menu = new MenuFlyout();
        void Add(string text, Action action, bool enabled = true)
        {
            var item = new MenuFlyoutItem { Text = text, IsEnabled = enabled };
            item.Click += (_, _) => action();
            menu.Items.Add(item);
        }
        Add("Open", () => _ = OpenWorkspaceAsync(id));
        if (workspace.ProjectRoot is not null)
            Add("Change project folder…", () => _ = SetProjectFolderAsync(id));
        Add("Rename", () => RenameWorkspace(pill, workspace));
        Add("Duplicate", () => SaveWorkspaces([.. _workspaces.Take(index + 1),
            workspace with { Id = Workspace.NewId(workspace.Name, _workspaces.Select(w => w.Id)), Name = $"{workspace.Name} copy" },
            .. _workspaces.Skip(index + 1)]));
        Add("Move left", () => Move(index, index - 1), index > 0);
        Add("Move right", () => Move(index, index + 1), index < _workspaces.Count - 1);
        Add("Add folder…", () => _ = AddFolderAsync(workspace.Id));
        Add("Add website…", () => AddWebsite(pill, workspace.Id));
        menu.Items.Add(new MenuFlyoutSeparator());
        Add("Export workspaces…", () => _ = ExportWorkspacesAsync());
        Add("Import workspaces…", () => _ = ImportWorkspacesAsync());
        menu.Items.Add(new MenuFlyoutSeparator());
        Add("Delete", () => SaveWorkspaces(_workspaces.Where(w => w.Id != id).ToArray()));
        if (args.TryGetPosition(pill, out var point))
            menu.ShowAt(pill, point);
        else
            menu.ShowAt(pill);
        PlayMenuSound(MenuCue.Open);

        void Move(int from, int to)
        {
            var list = _workspaces.ToList();
            (list[from], list[to]) = (list[to], list[from]);
            SaveWorkspaces(list);
        }
    }

    private void NewWorkspace()
    {
        var workspace = new Workspace(Workspace.NewId("Workspace", _workspaces.Select(w => w.Id)), "New workspace", Workspace.Icons[0], []);
        SaveWorkspaces([.. _workspaces, workspace]);
        _activeWorkspaceId = null;
        SelectWorkspace(workspace.Id, fromInput: true);
        if (WorkspacePills.Children.OfType<Button>().FirstOrDefault(pill => (string?)pill.Tag == workspace.Id) is { } pill)
            DispatcherQueue.TryEnqueue(() => RenameWorkspace(pill, workspace));
    }

    private void RenameWorkspace(FrameworkElement anchor, Workspace workspace) =>
        AskText(anchor, "Workspace name", workspace.Name, Workspace.MaxNameLength,
            name => UpdateWorkspace(workspace.Id, current => current with { Name = name }));

    private void AddWebsite(FrameworkElement anchor, string id) =>
        AskText(anchor, "Website address", "https://", 1024, address =>
        {
            var item = new WorkspaceItem(WorkspaceItemKind.Website,
                Uri.TryCreate(address, UriKind.Absolute, out var uri) ? uri.Host : address, address);
            if (!Workspace.IsValidItem(item))
            {
                Status.Text = "Use a full http or https address.";
                return;
            }
            UpdateWorkspace(id, current => current with { Items = [.. current.Items, item] });
        });

    private async Task AddFolderAsync(string id)
    {
        if (await PickWorkspaceFolderAsync() is { } folder && !_closed)
            UpdateWorkspace(id, current => current with
            {
                Items = [.. current.Items, new WorkspaceItem(WorkspaceItemKind.Folder, folder.Name, folder.Path)],
            });
    }

    /// <summary>Adds or removes a library app on a workspace (from a tile's context menu).</summary>
    private void ToggleWorkspaceApp(string workspaceId, GameEntry game) =>
        UpdateWorkspace(workspaceId, current => current.Items.Any(item => item.Kind == WorkspaceItemKind.App && item.Target == game.Id)
            ? current with { Items = current.Items.Where(item => !(item.Kind == WorkspaceItemKind.App && item.Target == game.Id)).ToArray() }
            : current with { Items = [.. current.Items, new WorkspaceItem(WorkspaceItemKind.App, game.Title, game.Id)] });

    private void UpdateWorkspace(string id, Func<Workspace, Workspace> change) =>
        SaveWorkspaces(_workspaces.Select(workspace => workspace.Id == id ? change(workspace) : workspace).ToArray());

    private void SaveWorkspaces(IReadOnlyList<Workspace> workspaces)
    {
        var valid = workspaces.Select(workspace => workspace.Normalize()).OfType<Workspace>().ToArray();
        _workspaces = valid;
        bool removedActive = _activeWorkspaceId is not null && valid.All(workspace => workspace.Id != _activeWorkspaceId);
        if (removedActive)
            _activeWorkspaceId = null;
        RenderWorkspaces();
        ShowApps();
        ApplyWorkspaceGraphics();
        if (_store is { } store)
        {
            _ = SaveWorkspaceSnapshotAsync(store, valid);
            if (removedActive)
                _ = SaveSettingAsync(store, ActiveWorkspaceSetting, string.Empty, "workspace selection");
        }
    }

    private async Task SaveWorkspaceSnapshotAsync(LibraryStore store, IReadOnlyList<Workspace> workspaces)
    {
        await _libraryWrites.WaitAsync();
        try
        {
            await Task.Run(() => store.SaveWorkspaces(workspaces));
        }
        catch (Exception error) when (IsLocalError(error))
        {
            if (!_closed)
                Status.Text = $"Could not save workspaces. {error.Message}";
        }
        finally
        {
            _libraryWrites.Release();
        }
    }

    private async Task ExportWorkspacesAsync()
    {
        var picker = new FileSavePicker { SuggestedFileName = "Helios workspaces" };
        picker.FileTypeChoices.Add("Helios workspaces", [WorkspaceDocument.FileExtension]);
        InitializeWithWindow.Initialize(picker, WindowNative.GetWindowHandle(_window));
        _picking = true;
        try
        {
            if (await picker.PickSaveFileAsync() is { } file)
            {
                await FileIO.WriteTextAsync(file, WorkspaceDocument.Export(_workspaces));
                Status.Text = $"Exported {_workspaces.Count} workspaces.";
            }
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not export workspaces. {error.Message}";
        }
        finally
        {
            _picking = false;
        }
    }

    private async Task ImportWorkspacesAsync()
    {
        var picker = new FileOpenPicker();
        picker.FileTypeFilter.Add(".json");
        InitializeWithWindow.Initialize(picker, WindowNative.GetWindowHandle(_window));
        _picking = true;
        try
        {
            if (await picker.PickSingleFileAsync() is not { } file)
                return;
            var imported = WorkspaceDocument.Import(await FileIO.ReadTextAsync(file), _workspaces.Select(w => w.Id));
            if (imported is null)
            {
                Status.Text = "That file is not a Helios workspaces export, or it comes from a newer version.";
                return;
            }
            SaveWorkspaces([.. _workspaces, .. imported]);
            Status.Text = $"Imported {imported.Count} workspaces.";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not import workspaces. {error.Message}";
        }
        finally
        {
            _picking = false;
        }
    }

    /// <summary>A small text prompt anchored to an element. Enter accepts, Escape or a click outside cancels.</summary>
    private static void AskText(FrameworkElement anchor, string label, string initial, int maxLength, Action<string> accept)
    {
        var box = new TextBox { Header = label, Text = initial, MaxLength = maxLength, MinWidth = 280, SelectionStart = initial.Length };
        var flyout = new Flyout { Content = box };
        box.KeyDown += (_, args) =>
        {
            if (args.Key != global::Windows.System.VirtualKey.Enter)
                return;
            args.Handled = true;
            string text = box.Text.Trim();
            flyout.Hide();
            if (text.Length > 0)
                accept(text);
        };
        flyout.Opened += (_, _) => box.Focus(FocusState.Programmatic);
        flyout.ShowAt(anchor);
    }
}
