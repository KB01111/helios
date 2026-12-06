using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using WinRT.Interop;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private const string CodingAppSetting = "codingApp";
    private IReadOnlyList<GameEntry> _codingApps = [];
    private string? _preferredCodingApp;
    private string? _persistedCodingApp;
    private int _codingAppSaveVersion;
    private bool _renderingCodingApps;

    private GameEntry? CodingApp => ProductivityApps.ResolveCodingApp(_codingApps, _preferredCodingApp);
    private GameEntry? PersistedCodingApp => ProductivityApps.ResolveCodingApp(_codingApps, _persistedCodingApp);

    private void RefreshCodingApps()
    {
        var previous = PersistedCodingApp;
        _codingApps = ProductivityApps.InstalledCodingApps(_games);
        RenderCodingAppSetting();
        if (previous != PersistedCodingApp)
            PublishShellProjects();
    }

    private void RenderCodingAppSetting()
    {
        var choices = new List<CodingAppChoice> { new(null, "Automatic (T3 Code first)") };
        choices.AddRange(_codingApps.Where(app => app.Id != ProductivityApps.DefaultCodingAppId)
            .Select(app => new CodingAppChoice(app.Id, app.Title)));
        if (_preferredCodingApp is not null && choices.All(choice => choice.Id != _preferredCodingApp))
            choices.Add(new(_preferredCodingApp, "Previous selection (unavailable)"));

        _renderingCodingApps = true;
        CodingAppPicker.ItemsSource = choices;
        CodingAppPicker.SelectedItem = choices.First(choice => choice.Id == _preferredCodingApp);
        CodingAppPicker.IsEnabled = _store is not null;
        _renderingCodingApps = false;

        RenderCodingAppSummary();
    }

    private void RenderCodingAppSummary()
    {
        var app = CodingApp;
        CodingHomeButton.Content = app is null ? "Open coding app" : $"Open {app.Title}";
        CodingHomeButton.Visibility = Visible(app is not null);
        OpenCodingButton.IsEnabled = app is not null;
        CodingAppHint.Text = app is null ? "No coding apps found. Refresh the library after installing one." : $"Opens {app.Title} from Home and the command palette.";
        RenderProjectSelection();
    }

    private void CodingAppChanged(object sender, SelectionChangedEventArgs args)
    {
        if (_renderingCodingApps || _store is not { } store || CodingAppPicker.SelectedItem is not CodingAppChoice choice)
            return;
        _preferredCodingApp = choice.Id;
        int version = ++_codingAppSaveVersion;
        RenderCodingAppSummary();
        _ = SaveCodingAppAsync(store, choice.Id, version);
    }

    private async Task SaveCodingAppAsync(LibraryStore store, string? id, int version)
    {
        if (await SaveSettingAsync(store, CodingAppSetting, id ?? string.Empty, "default coding app"))
        {
            _persistedCodingApp = id;
            PublishShellProjects();
        }
        else if (!_closed && version == _codingAppSaveVersion)
        {
            _preferredCodingApp = _persistedCodingApp;
            RenderCodingAppSetting();
        }
    }

    private Task OpenCodingAppAsync()
    {
        if (CodingApp is { } app)
        {
            bool packaged = GameEntry.IsValidTarget(GameSource.Windows, app.Target);
            bool executable = Path.IsPathFullyQualified(app.Target) && app.Target.EndsWith(".exe", StringComparison.OrdinalIgnoreCase);
            if (packaged || executable)
            {
                var match = TaskWindows.List(new HashSet<nint> { WindowNative.GetWindowHandle(_window) }).FirstOrDefault(window =>
                    packaged ? string.Equals(window.IconSource, @"shell:AppsFolder\" + app.Target, StringComparison.OrdinalIgnoreCase)
                        : string.Equals(window.ProcessPath, app.Target, StringComparison.OrdinalIgnoreCase));
                if (match is not null && TaskWindows.IsSameWindow(match) && TaskWindows.Activate(match.Handle))
                    return Task.CompletedTask;
            }
            return LaunchAsync(app);
        }
        Status.Text = "No coding apps found. Refresh the library after installing one.";
        OpenSettingsPage(SettingsPage.Apps);
        return Task.CompletedTask;
    }

    private async void OpenCodingAppClicked(object sender, RoutedEventArgs args) => await OpenCodingAppAsync();

    private sealed record CodingAppChoice(string? Id, string Title)
    {
        public override string ToString() => Title;
    }
}
