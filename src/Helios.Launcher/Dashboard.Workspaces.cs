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
/// Workspaces: named groups of apps, folders, sites and commands. On the desktop Home they are the desktops in the
/// dock: selecting one puts its items on the desktop as icons; opening one also starts the items marked to launch
/// (never everything). In Xbox mode a workspace is a logical group of full-screen apps, not a window layout.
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
            await _libraryWrites.WaitAsync();
            IReadOnlyList<Workspace> workspaces;
            string? active;
            string? migrationError;
            try
            {
                (workspaces, active, migrationError) = await Task.Run(() =>
                {
                    var saved = store.ReadOrSeedWorkspaces();
                    string? errorMessage = null;
                    try
                    {
                        if (store.GetSetting(ShellProjectFile.MigrationSetting) is null)
                        {
                            var imported = ShellProjectFile.ImportLegacyPins(_window.DataDirectory, saved);
                            if (!ReferenceEquals(saved, imported))
                                store.SaveWorkspaces(imported);
                            saved = imported;
                            store.SetSetting(ShellProjectFile.MigrationSetting, "1");
                        }
                    }
                    catch (Exception error) when (IsLocalError(error) || error is System.Text.Json.JsonException)
                    {
                        errorMessage = error.Message;
                    }
                    return (saved, store.GetSetting(ActiveWorkspaceSetting), errorMessage);
                });
            }
            finally
            {
                _libraryWrites.Release();
            }
            if (_closed)
                return;
            if (migrationError is not null)
                Status.Text = $"Could not import legacy project pins. {migrationError}";
            _workspaces = workspaces;
            _activeWorkspaceId = workspaces.Any(workspace => workspace.Id == active) ? active : null;
            _shellProjectsLoadFailed = false;
            _shellProjectsLoaded = true;
            while (_pendingShellProjects.TryDequeue(out var edit))
                _ = ApplyShellProjectEditAsync(edit);
            PublishShellProjects();
            _commandHistory = await Task.Run(store.ReadCommandHistory);
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not load workspaces. {error.Message}";
            _shellProjectsLoadFailed = true;
            while (_pendingShellProjects.TryDequeue(out var edit))
                _ = ReplyToProjectEditAsync(edit.Link, edit.RequestId, "Could not load projects in Helios Launcher.");
        }
        RenderWorkspaces();
        ShowApps();
        ApplyWorkspaceGraphics();
        UpdateDock();
    }

    // ---- Home focus ----

    /// <summary>
    /// Work is the desktop (icons, widgets with Projects, and the dock) and Play is the console home with the game hero
    /// and shelves, windowed and full screen alike; full screen, Work and Play are the bar's first two tabs.
    /// </summary>
    private void ApplyHomeFocus()
    {
        ProjectsPanel.Visibility = Visible(ShellWorkHome);
        WorkspacesRow.Visibility = Visible(ShellWorkHome);
        ApplyHeroVisibility();
        UIElement[] order = ShellWorkHome
            ? [WorkspacesRow, AppsRow, HeroArea, ShelfRow, FavoritesRow]
            : [WorkspacesRow, HeroArea, ShelfRow, AppsRow, FavoritesRow];
        for (int i = 0; i < order.Length; i++)
        {
            int current = HomePane.Children.IndexOf(order[i]);
            if (current >= 0 && current != i)
            {
                HomePane.Children.RemoveAt(current);
                HomePane.Children.Insert(i, order[i]);
            }
        }
        if (_ready)
            ShowHome();
        else
            ShowApps();
        ApplyLayoutMetrics();
        ApplyHomeSurface();
    }

    // ---- Pills ----

    /// <summary>The workspaces as desktops in the dock: icons, with the selected one wide enough to show its name.</summary>
    private Panel WorkspacePillHost => WorkspacePills;

    private void RenderWorkspaces()
    {
        // The pills are desktops in the dock. Full screen, pinned projects are listed in the Projects widget instead.
        var pills = WorkspacePillHost;
        WorkspacePills.Children.Clear();
        ShellWorkspacePills.Children.Clear();
        pills.Children.Add(WorkspacePill(null, "", "All apps"));
        foreach (var workspace in _workspaces.Where(workspace => !_shellHome || workspace.ProjectRoot is null))
            pills.Children.Add(WorkspacePill(workspace.Id, workspace.Icon, workspace.Name));
        var add = new Button
        {
            Content = new FontIcon { Glyph = "", FontSize = 14 },
            Style = AppResources.Get<Style>("HeliosDockButton"),
            Foreground = ThemeBrush("HeliosMuted"),
            IsEnabled = _shellProjectsLoaded,
        };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(add, "New workspace");
        ToolTipService.SetToolTip(add, "New workspace");
        add.Click += (_, _) => _ = NewWorkspaceAsync();
        WireDockButton(add);
        pills.Children.Add(add);
        WorkspacesRow.Visibility = Visible(ShellWorkHome);
        PinProjectButton.IsEnabled = _shellProjectsLoaded;
        RenderProjects();
        RenderWorkspaceShortcuts();
        RenderActiveWorkspaceStatus();
        MagnifyDock(); // The pills were rebuilt: a hot pill that went away no longer holds the wave.
        if (AnimationsEnabled && (DesktopShowing || ShellWorkHome && _screen == Screen.Home))
            Motion.Stagger(pills.Children, new Vector3(0, 8, 0), stepMs: 26, durationMs: 360, limit: 12);
    }

    private Button WorkspacePill(string? id, string glyph, string name)
    {
        var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        content.Children.Add(new FontIcon { Glyph = glyph, FontSize = 17 });
        content.Children.Add(new TextBlock { Text = name, VerticalAlignment = VerticalAlignment.Center, MaxWidth = 180, TextTrimming = TextTrimming.CharacterEllipsis });
        var pill = new Button
        {
            Content = content,
            Style = AppResources.Get<Style>("HeliosDockButton"),
            Tag = id,
        };
        ToolTipService.SetToolTip(pill, id is null ? "All apps" : $"{name} (right-click for more)");
        StyleWorkspacePill(pill, id == _activeWorkspaceId, name);
        WireDockButton(pill);
        pill.Click += (_, _) => SelectWorkspace(id, fromInput: true);
        if (id is not null)
            pill.ContextRequested += WorkspaceContextRequested;
        return pill;
    }

    /// <summary>
    /// The selected desktop sits in a soft wash of the accent and shows its name; the others are icons. The dock's
    /// one solid accent stays the search button. High contrast keeps the system highlight pair for legibility.
    /// </summary>
    private void StyleWorkspacePill(Button pill, bool selected, string name)
    {
        StyleChip(pill, selected);
        if (!selected)
            pill.Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent);
        else if (!_highContrast)
        {
            pill.Background = ThemeBrush("HeliosAccentSoft");
            pill.Foreground = ThemeBrush("TextFillColorPrimaryBrush");
        }
        pill.Padding = new Thickness(selected ? 16 : 11, 0, selected ? 16 : 11, 0);
        if (pill.Content is StackPanel { Children: [_, TextBlock label] })
            label.Visibility = Visible(selected);
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(pill, selected ? $"{name} workspace, selected" : $"{name} workspace");
    }

    private void SelectWorkspace(string? id, bool fromInput)
    {
        if (id == _activeWorkspaceId)
            return;
        _activeWorkspaceId = id;
        if (fromInput)
            PlayMenuSound(MenuCue.Switch);
        foreach (var pill in WorkspacePillHost.Children.OfType<Button>().Concat(ProjectPills.Children.OfType<Button>()))
        {
            if (pill.Content is StackPanel { Children: [_, TextBlock label] })
            {
                bool selected = (string?)pill.Tag == id;
                StyleWorkspacePill(pill, selected, label.Text);
                if (selected && AnimationsEnabled)
                    Motion.Enter(label, new Vector3(-6, 0, 0), 260);
            }
        }
        RenderProjectSelection();
        RenderWorkspaceShortcuts();
        RenderActiveWorkspaceStatus();
        ShowApps();
        ApplyWorkspaceGraphics();
        if (AnimationsEnabled && DesktopShowing)
            StaggerDesktop(0, iconsOnly: true);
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
        if (_shellHome && (_screen != Screen.Home || !ShellWorkHome))
            ShowShellHome(HomeFocus.Work);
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
        {
            Add("Change project folder…", () => _ = SetProjectFolderAsync(id));
            Add("Unpin project folder", () => UpdateWorkspace(id, current => current with { ProjectRoot = null }));
        }
        Add("Rename", () => RenameWorkspace(pill, workspace));
        Add("Duplicate", () => _ = SaveWorkspaces(current =>
        {
            var list = current.ToList();
            int at = list.FindIndex(item => item.Id == id);
            if (at < 0)
                return null;
            var source = list[at];
            list.Insert(at + 1, source with
            {
                Id = Workspace.NewId(source.Name, list.Select(w => w.Id)), Name = $"{source.Name} copy",
            });
            return list;
        }));
        Add("Move left", () => Move(-1), index > 0);
        Add("Move right", () => Move(1), index < _workspaces.Count - 1);
        Add("Add folder…", () => _ = AddFolderAsync(workspace.Id));
        Add("Add website…", () => AddWebsite(pill, workspace.Id));
        menu.Items.Add(new MenuFlyoutSeparator());
        Add("Export workspaces…", () => _ = ExportWorkspacesAsync());
        Add("Import workspaces…", () => _ = ImportWorkspacesAsync());
        menu.Items.Add(new MenuFlyoutSeparator());
        Add("Delete", () => _ = SaveWorkspaces(current => current.Where(w => w.Id != id).ToArray()));
        if (args.TryGetPosition(pill, out var point))
            menu.ShowAt(pill, point);
        else
            menu.ShowAt(pill);
        PlayMenuSound(MenuCue.Open);

        void Move(int step) => _ = SaveWorkspaces(current =>
        {
            var list = current.ToList();
            int from = list.FindIndex(item => item.Id == id);
            int to = from + step;
            if (from < 0 || to < 0 || to >= list.Count)
                return null;
            (list[from], list[to]) = (list[to], list[from]);
            return list;
        });
    }

    private async Task NewWorkspaceAsync()
    {
        Workspace? workspace = null;
        if (!await SaveWorkspaces(current =>
        {
            workspace = new Workspace(Workspace.NewId("Workspace", current.Select(w => w.Id)), "New workspace", Workspace.Icons[0], []);
            return (Workspace[])[.. current, workspace];
        }) || workspace is null || _closed || !_workspaces.Any(item => item.Id == workspace.Id))
            return;
        SelectWorkspace(workspace.Id, fromInput: true);
        if (WorkspacePillHost.Children.OfType<Button>().FirstOrDefault(pill => (string?)pill.Tag == workspace.Id) is { } pill)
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
            UpdateWorkspace(id, current => current with { Items = (WorkspaceItem[])[.. current.Items, item] });
        });

    private async Task AddFolderAsync(string id)
    {
        if (await PickWorkspaceFolderAsync() is { } folder && !_closed)
            UpdateWorkspace(id, current => current with
            {
                Items = (WorkspaceItem[])[.. current.Items, new WorkspaceItem(WorkspaceItemKind.Folder, folder.Name, folder.Path)],
            });
    }

    /// <summary>Adds or removes a library app on a workspace (from a tile's context menu).</summary>
    private void ToggleWorkspaceApp(string workspaceId, GameEntry game) =>
        UpdateWorkspace(workspaceId, current => current.Items.Any(item => item.Kind == WorkspaceItemKind.App && item.Target == game.Id)
            ? current with { Items = current.Items.Where(item => !(item.Kind == WorkspaceItemKind.App && item.Target == game.Id)).ToArray() }
            : current with { Items = (WorkspaceItem[])[.. current.Items, new WorkspaceItem(WorkspaceItemKind.App, game.Title, game.Id)] });

    private void UpdateWorkspace(string id, Func<Workspace, Workspace> change) =>
        _ = SaveWorkspaces(current => current.Select(workspace => workspace.Id == id ? change(workspace) : workspace).ToArray());

    private async Task<bool> SaveWorkspaces(Func<IReadOnlyList<Workspace>, IReadOnlyList<Workspace>?> edit)
    {
        if (!_shellProjectsLoaded || _store is not { } store || _closed)
            return false;
        await _libraryWrites.WaitAsync();
        try
        {
            if (_closed || edit(_workspaces) is not { } proposed)
                return false;
            if (ReferenceEquals(proposed, _workspaces))
                return true;

            // Build each edit from the last committed list. A failed write never
            // reaches the UI or becomes part of a later queued edit.
            var valid = proposed.Select(workspace => workspace.Normalize()).OfType<Workspace>().ToArray();
            try
            {
                await Task.Run(() => store.SaveWorkspaces(valid));
            }
            catch (Exception error) when (IsLocalError(error))
            {
                if (!_closed)
                    Status.Text = $"Could not save workspaces. {error.Message}";
                return false;
            }
            _workspaces = valid;
            if (!_closed)
            {
                if (_activeWorkspaceId is not null && valid.All(workspace => workspace.Id != _activeWorkspaceId))
                {
                    _activeWorkspaceId = null;
                    _ = SaveSettingAsync(store, ActiveWorkspaceSetting, string.Empty, "workspace selection");
                }
                PublishShellProjects();
                RenderWorkspaces();
                ShowApps();
                ApplyWorkspaceGraphics();
            }
            return true;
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
        if (!_shellProjectsLoaded)
            return;
        var picker = new FileOpenPicker();
        picker.FileTypeFilter.Add(".json");
        InitializeWithWindow.Initialize(picker, WindowNative.GetWindowHandle(_window));
        _picking = true;
        try
        {
            if (await picker.PickSingleFileAsync() is not { } file)
                return;
            var document = await FileIO.ReadTextAsync(file);
            int importedCount = 0;
            if (await SaveWorkspaces(current =>
            {
                var imported = WorkspaceDocument.Import(document, current.Select(w => w.Id));
                if (imported is null)
                {
                    Status.Text = "That file is not a Helios workspaces export, or it comes from a newer version.";
                    return null;
                }
                importedCount = imported.Count;
                return (Workspace[])[.. current, .. imported];
            }))
                Status.Text = $"Imported {importedCount} workspaces.";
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
