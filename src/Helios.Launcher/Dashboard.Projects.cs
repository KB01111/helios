using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Storage;
using Windows.Storage.Pickers;
using WinRT.Interop;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private bool _openingProject;

    private void RenderProjects()
    {
        ProjectPills.Children.Clear();
        foreach (var project in _workspaces.Where(workspace => workspace.ProjectRoot is not null))
        {
            var button = WorkspacePill(project.Id, project.Icon, project.Name);
            button.Style = AppResources.Get<Style>("HeliosShellAction");
            ToolTipService.SetToolTip(button, project.ProjectRoot);
            ProjectPills.Children.Add(button);
        }
        ProjectsScroll.Visibility = Visible(ProjectPills.Children.Count > 0);
        RenderProjectSelection();
    }

    private void RenderProjectSelection()
    {
        var project = ActiveWorkspace;
        var root = project?.ProjectRoot;
        ProjectSelection.Visibility = Visible(root is not null);
        ProjectEmpty.Visibility = Visible(ProjectPills.Children.Count == 0);
        ProjectName.Text = root is null ? string.Empty : project!.Name;
        ProjectPath.Text = root is null ? string.Empty : DisplayPath(root);
        ToolTipService.SetToolTip(ProjectPath, root);
        ProjectIssue.Visibility = Visibility.Collapsed;
        ProjectCodingText.Text = CodingApp is { } coding ? $"Open {coding.Title}" : "Coding app";
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(ProjectCoding, ProjectCodingText.Text);
        var tools = new MenuFlyout();
        foreach (var app in _games.Where(game => game.IsApp && game.IsAvailable))
        {
            if (ProductivityApps.TerminalCommand(app.Target) is not { } command)
                continue;
            var item = new MenuFlyoutItem { Text = app.Title };
            item.Click += async (_, _) => await RunProjectActionAsync(path => TerminalToolLaunch.Open(command, path));
            tools.Items.Add(item);
        }
        ProjectTools.Visibility = Visible(tools.Items.Count > 0);
        ProjectTools.Flyout = tools;
    }

    /// <summary>Shortens the user's profile folder to <c>~</c> so the project's own folders stay visible on one line.</summary>
    private static string DisplayPath(string root)
    {
        string profile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile).TrimEnd('\\');
        return profile.Length > 0 && root.StartsWith(profile + '\\', StringComparison.OrdinalIgnoreCase)
            ? "~" + root[profile.Length..]
            : root;
    }

    private async Task<StorageFolder?> PickWorkspaceFolderAsync()
    {
        if (_picking)
            return null;
        _picking = true;
        try
        {
            var picker = new FolderPicker();
            picker.FileTypeFilter.Add("*");
            InitializeWithWindow.Initialize(picker, WindowNative.GetWindowHandle(_window));
            return await picker.PickSingleFolderAsync();
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not open the folder picker. {error.Message}";
            return null;
        }
        finally
        {
            _picking = false;
        }
    }

    private async Task SetProjectFolderAsync(string? workspaceId = null)
    {
        if (!_shellProjectsLoaded || await PickWorkspaceFolderAsync() is not { } folder || _closed)
            return;

        if (Workspace.NormalizeProjectRoot(folder.Path) is not { } root)
        {
            Status.Text = "Choose a project folder on a Windows drive.";
            return;
        }

        string? selectedId = null;
        if (await SaveWorkspaces(current =>
        {
            var existing = current.FirstOrDefault(project =>
                string.Equals(project.ProjectRoot, root, StringComparison.OrdinalIgnoreCase));
            if (existing is not null)
            {
                if (workspaceId is not null && workspaceId != existing.Id)
                {
                    Status.Text = $"That folder is already pinned as {existing.Name}.";
                    return null;
                }
                if (workspaceId is null)
                    selectedId = existing.Id;
                return current;
            }
            if (workspaceId is not null)
            {
                if (!current.Any(project => project.Id == workspaceId))
                    return null;
                return current.Select(project => project.Id == workspaceId ? project with { ProjectRoot = root } : project).ToArray();
            }
            var project = ShellProjectFile.CreateProject(current, root, folder.DisplayName);
            selectedId = project.Id;
            return (Workspace[])[.. current, project];
        }) && !_closed)
        {
            if (selectedId is not null && _workspaces.Any(project => project.Id == selectedId))
                SelectWorkspace(selectedId, fromInput: true);
            if ((selectedId ?? workspaceId) is { } id)
                FocusProjectPill(id);
        }
    }

    private void FocusProjectPill(string id)
    {
        if (_screen == Screen.Home && ShellWorkHome
            && ProjectPills.Children.OfType<Button>().FirstOrDefault(button => (string?)button.Tag == id) is { } pill)
            pill.Focus(FocusState.Programmatic);
    }

    private async Task RunProjectActionAsync(Action<string> open)
    {
        if (_openingProject || ActiveWorkspace is not { ProjectRoot: { } path } project)
            return;
        _openingProject = true;
        try
        {
            await Task.Run(() =>
            {
                if (!Directory.Exists(path))
                    throw new DirectoryNotFoundException("Choose the current location of this project.");
                open(path);
            });
        }
        catch (DirectoryNotFoundException)
        {
            if (!_closed && ActiveWorkspace == project)
                ProjectIssue.Visibility = Visibility.Visible;
            Status.Text = "Project folder is unavailable.";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not open the project action. {error.Message}";
        }
        finally
        {
            _openingProject = false;
        }
    }

    private async void PinProjectClicked(object sender, RoutedEventArgs args) => await SetProjectFolderAsync();
    private async void ChangeProjectFolderClicked(object sender, RoutedEventArgs args)
    {
        if (ActiveWorkspace is { } project)
            await SetProjectFolderAsync(project.Id);
    }
    private async void ProjectFolderClicked(object sender, RoutedEventArgs args) =>
        await RunProjectActionAsync(path => GameLaunch.Open(path));
    private async void ProjectTerminalClicked(object sender, RoutedEventArgs args) =>
        await RunProjectActionAsync(TerminalToolLaunch.OpenShell);

    private async void ProjectCodingClicked(object sender, RoutedEventArgs args)
    {
        if (CodingApp is { } app)
        {
            if (ProductivityApps.TerminalCommand(app.Target) is { } command)
            {
                await RunProjectActionAsync(path => TerminalToolLaunch.Open(command, path));
                return;
            }
            if (Path.IsPathFullyQualified(app.Target) && app.Target.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
            {
                await RunProjectActionAsync(path =>
                {
                    var start = new System.Diagnostics.ProcessStartInfo(app.Target)
                    {
                        UseShellExecute = false,
                        WorkingDirectory = path,
                    };
                    start.ArgumentList.Add(path);
                    using var process = System.Diagnostics.Process.Start(start);
                });
                return;
            }
            if (Path.IsPathFullyQualified(app.Target) && app.Target.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase))
            {
                await RunProjectActionAsync(path => GameLaunch.Open(app.Target, path, QuoteShellArgument(path)));
                return;
            }
        }
        await OpenCodingAppAsync();
    }

    private static string QuoteShellArgument(string value)
    {
        int trailingBackslashes = value.Length - value.TrimEnd('\\').Length;
        return $"\"{value}{new string('\\', trailingBackslashes)}\"";
    }
}
