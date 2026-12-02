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

    private async void QuickControlsClicked(object sender, RoutedEventArgs args) => await OpenHomeMenuAsync(quickControls: true);

    private async Task OpenHomeMenuAsync(bool quickControls = false)
    {
        if (_homeMenu is not null || PowerMenuOpen || IntroShowing || _closed || XamlRoot is null)
            return;

        var previous = FocusManager.GetFocusedElement(XamlRoot) as Control;
        var items = new StackPanel { Spacing = 8 };
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot,
            RequestedTheme = ActualTheme,
            Title = quickControls ? "Quick controls" : "Home menu",
            Content = items,
            CloseButtonText = "Close",
        };
        Action? destination = null;
        dialog.GettingFocus += MenuGettingFocus;
        dialog.Closing += (_, _) =>
        {
            if (destination is null)
                PlayMenuSound(MenuCue.Back);
        };

        void AddAction(string label, Action action)
        {
            var button = new Button
            {
                Content = label,
                Style = AppResources.Get<Style>(quickControls ? "HeliosShellAction" : "HeliosPill"),
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
            };
            button.Click += (_, _) =>
            {
                if (destination is not null)
                    return;
                destination = action;
                dialog.Hide();
            };
            items.Children.Add(button);
        }

        if (quickControls)
        {
            AddAction("Audio output", () => OpenSystemSurface("ms-settings:sound", "Windows Sound settings"));
            if (_media?.Current is not null)
                AddAction("Media controls", OpenIsland);
            AddAction("Bluetooth", () => OpenSettingsPage(SettingsPage.Bluetooth));
            AddAction("Display and HDR", () => OpenSettingsPage(SettingsPage.Display));
            AddAction("Power", () => OpenPowerMenu(fromClose: false));
        }
        else
        {
            AddAction("Helios Home", () => Navigate(Screen.Home, MenuCue.Switch));
            AddAction("Library", ShowGameLibrary);
            AddAction("File Explorer", OpenFileExplorer);
            AddAction(CodingApp is { } coding ? $"Open {coding.Title}" : "Open coding app", () => _ = OpenCodingAppAsync());
            AddAction("Bluetooth devices", () => OpenSettingsPage(SettingsPage.Bluetooth));
            AddAction("Switch apps", () =>
            {
                PlayMenuSound(MenuCue.Open);
                OpenSwitcher(controller: _controllerInput);
            });
            AddAction("Apps", () =>
            {
                PlayMenuSound(MenuCue.Switch);
                ManageAppsClicked(this, new RoutedEventArgs());
            });
            AddAction("Open Game Bar", () =>
            {
                PlayMenuSound(MenuCue.Confirm);
                OpenSystemSurface("ms-gamebar:", "Game Bar");
            });
            AddAction("Power options", () => OpenPowerMenu(fromClose: false));
        }

        dialog.Opened += (_, _) => items.Children.OfType<Button>().FirstOrDefault()?.Focus(FocusState.Programmatic);

        _homeMenu = dialog;
        UpdateControllerPolling();
        try
        {
            PlayMenuSound(MenuCue.Open);
            await dialog.ShowAsync();
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not open {dialog.Title}. {error.Message}";
        }
        finally
        {
            _homeMenu = null;
            if (!_closed)
            {
                UpdateControllerPolling();
                (previous ?? (quickControls ? QuickControlsButton : HomeMenuButton)).Focus(FocusState.Programmatic);
            }
        }
        if (!_closed)
            destination?.Invoke();
    }

    private void OpenFileExplorer()
    {
        string explorer = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe");
        OpenSystemSurface(explorer, "File Explorer");
    }
}
