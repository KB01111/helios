using Helios.Library;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private const string CodingAppSetting = "codingApp";
    private IReadOnlyList<GameEntry> _codingApps = [];
    private string? _preferredCodingApp;
    private bool _renderingCodingApps;

    private GameEntry? CodingApp => ProductivityApps.ResolveCodingApp(_codingApps, _preferredCodingApp);

    private void RefreshCodingApps()
    {
        _codingApps = ProductivityApps.InstalledCodingApps(_games);
        RenderCodingAppSetting();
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
    }

    private void CodingAppChanged(object sender, SelectionChangedEventArgs args)
    {
        if (_renderingCodingApps || _store is not { } store || CodingAppPicker.SelectedItem is not CodingAppChoice choice)
            return;
        _preferredCodingApp = choice.Id;
        RenderCodingAppSummary();
        _ = SaveSettingAsync(store, CodingAppSetting, choice.Id ?? string.Empty, "default coding app");
    }

    private Task OpenCodingAppAsync()
    {
        if (CodingApp is { } app)
            return LaunchAsync(app);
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
