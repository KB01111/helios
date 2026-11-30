using System;
using System.Runtime.InteropServices;
using System.Threading.Tasks;
using Microsoft.Gaming.XboxGameBar;
using Windows.System;
using Windows.UI.Core;
using Windows.UI.Xaml;
using Windows.UI.Xaml.Controls;
using Windows.UI.Xaml.Navigation;

namespace Helios.GameBarWidget;

public sealed partial class HomePage : Page
{
    private const string LauncherFamily = "KB01111.HeliosLauncher_5kwfp535vx8rc";
    private XboxGameBarWidget _widget;
    private bool _opening;

    public HomePage() => InitializeComponent();

    protected override void OnNavigatedTo(NavigationEventArgs args)
    {
        _widget = (XboxGameBarWidget)args.Parameter;
        RequestedTheme = _widget.RequestedTheme;
        _widget.RequestedThemeChanged += WidgetStateChanged;
        _widget.VisibleChanged += WidgetStateChanged;
        Unloaded += Unsubscribe;
    }

    private void Unsubscribe(object sender, RoutedEventArgs args)
    {
        _widget.RequestedThemeChanged -= WidgetStateChanged;
        _widget.VisibleChanged -= WidgetStateChanged;
        Unloaded -= Unsubscribe;
    }

    private async void WidgetStateChanged(XboxGameBarWidget sender, object args) =>
        await Dispatcher.RunAsync(CoreDispatcherPriority.Normal, () =>
        {
            RequestedTheme = sender.RequestedTheme;
            if (!sender.Visible)
                Status.Visibility = Visibility.Collapsed;
        });

    private void BackClicked(object sender, RoutedEventArgs args) => _widget.Close();
    private async void HomeClicked(object sender, RoutedEventArgs args) => await OpenHeliosAsync("home");
    private async void LibraryClicked(object sender, RoutedEventArgs args) => await OpenHeliosAsync("library");

    private async Task OpenHeliosAsync(string page)
    {
        if (_opening)
            return;
        _opening = true;
        HomeButton.IsEnabled = LibraryButton.IsEnabled = false;
        Status.Visibility = Visibility.Collapsed;
        try
        {
            var options = new LauncherOptions { TargetApplicationPackageFamilyName = LauncherFamily };
            if (await _widget.LaunchUriAsync(new Uri($"helios-launcher://{page}"), options))
                return;
            ShowError("Helios Launcher could not open. Check that it is installed for this Windows user.");
        }
        catch (Exception error) when (error is COMException or InvalidOperationException or UnauthorizedAccessException)
        {
            ShowError($"Windows could not open Helios Launcher (0x{error.HResult:X8}).");
        }
        finally
        {
            _opening = false;
            HomeButton.IsEnabled = LibraryButton.IsEnabled = true;
        }
    }

    private void ShowError(string message)
    {
        Status.Text = message;
        Status.Visibility = Visibility.Visible;
    }
}
