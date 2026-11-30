using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private ContentDialog? _homeMenu;

    private async void HomeMenuClicked(object sender, RoutedEventArgs args) => await OpenHomeMenuAsync();

    private async void HomeMenuShortcutInvoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        if (PowerMenuOpen || IntroShowing)
            return;
        args.Handled = true;
        SetInputSource(false);
        await OpenHomeMenuAsync();
    }

    private async Task OpenHomeMenuAsync()
    {
        if (_homeMenu is not null || PowerMenuOpen || IntroShowing || _closed || XamlRoot is null)
            return;

        var previous = FocusManager.GetFocusedElement(XamlRoot) as Control;
        var items = new StackPanel { Spacing = 8 };
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot,
            RequestedTheme = ActualTheme,
            Title = "Home menu",
            Content = items,
            CloseButtonText = "Close",
        };

        Action? destination = null;
        void AddAction(string label, Action action)
        {
            var button = new Button
            {
                Content = label,
                Style = (Style)Application.Current.Resources["HeliosPill"],
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
            };
            button.Click += (_, _) =>
            {
                destination = action;
                dialog.Hide();
            };
            items.Children.Add(button);
        }

        AddAction("Helios Home", () => Navigate(Screen.Home));
        AddAction("Library", () => Navigate(Screen.Library));
        AddAction("Switch apps", () => OpenSwitcher(controller: _controllerInput));
        AddAction("Apps", () => ManageAppsClicked(this, new RoutedEventArgs()));
        AddAction("Open Game Bar", () => OpenSystemSurface("ms-gamebar:", "Game Bar"));
        AddAction("Power options", () => OpenPowerMenu(fromClose: false));

        _homeMenu = dialog;
        UpdateControllerPolling();
        try
        {
            await dialog.ShowAsync();
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not open the Home menu. {error.Message}";
        }
        finally
        {
            _homeMenu = null;
            if (!_closed)
            {
                UpdateControllerPolling();
                (previous ?? HomeMenuButton).Focus(FocusState.Programmatic);
            }
        }
        if (!_closed)
            destination?.Invoke();
    }
}
