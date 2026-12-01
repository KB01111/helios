using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.Devices.Radios;
using DevicePairingResultStatus = Windows.Devices.Enumeration.DevicePairingResultStatus;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private CancellationTokenSource? _bluetoothScan;
    private bool _bluetoothPairing;
    private bool BluetoothPageOpen => !_closed && _screen == Screen.Settings && _settingsPage == SettingsPage.Bluetooth;

    private async void ScanBluetoothClicked(object sender, RoutedEventArgs args) => await RefreshBluetoothAsync(discover: true);

    private void OpenBluetoothSettingsClicked(object sender, RoutedEventArgs args) =>
        OpenSystemSurface("ms-settings:bluetooth", "Windows Bluetooth settings");

    private void StopBluetoothScan()
    {
        var scan = _bluetoothScan;
        _bluetoothScan = null;
        scan?.Cancel();
        if (scan is not null && !_bluetoothPairing)
            BluetoothProgress.IsActive = false; // The cancelled scan no longer owns the ring.
    }

    private async Task RefreshBluetoothAsync(bool discover = false, string? pairingMessage = null)
    {
        if (!BluetoothPageOpen || _bluetoothScan is not null || _bluetoothPairing)
            return;

        using var scan = new CancellationTokenSource(TimeSpan.FromSeconds(discover ? 25 : 8));
        _bluetoothScan = scan;
        BluetoothProgress.IsActive = true;
        BluetoothStatus.Text = pairingMessage ?? (discover ? "Searching for nearby Bluetooth devices…" : "Reading Bluetooth devices…");
        NearbyBluetoothDevices.Children.Clear();
        NearbyBluetoothHeading.Visibility = Visibility.Collapsed;
        try
        {
            var snapshot = await BluetoothDevices.ReadAsync(discover, scan.Token);
            if (BluetoothPageOpen && ReferenceEquals(_bluetoothScan, scan))
                RenderBluetooth(snapshot, discover, pairingMessage);
        }
        catch (OperationCanceledException)
        {
            if (BluetoothPageOpen && ReferenceEquals(_bluetoothScan, scan))
                BluetoothStatus.Text = "Bluetooth search timed out. Try again or open Windows Bluetooth settings.";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            if (BluetoothPageOpen && ReferenceEquals(_bluetoothScan, scan))
                BluetoothStatus.Text = "Windows could not read Bluetooth devices. Open Windows Bluetooth settings to continue.";
            System.Diagnostics.Debug.WriteLine(error);
        }
        finally
        {
            if (ReferenceEquals(_bluetoothScan, scan))
            {
                _bluetoothScan = null;
                BluetoothProgress.IsActive = false;
            }
        }
    }

    private void RenderBluetooth(BluetoothSnapshot snapshot, bool discovered, string? pairingMessage)
    {
        PairedBluetoothDevices.Children.Clear();
        bool available = snapshot.HasAdapter && snapshot.Radio is not (RadioState.Off or RadioState.Disabled);
        PairedBluetoothHeading.Visibility = Visible(available);
        NearbyBluetoothHeading.Visibility = Visible(available && discovered);
        var paired = snapshot.Devices.Where(device => device.Paired).ToArray();
        var nearby = snapshot.Devices.Where(device => !device.Paired).ToArray();
        BluetoothStatus.Text = pairingMessage ?? (available ? "Bluetooth devices on this PC"
            : snapshot.HasAdapter ? "Bluetooth is off. Turn it on in Windows Bluetooth settings."
            : "Windows did not report a Bluetooth adapter.");
        if (!available)
            return;

        if (paired.Length == 0)
            AddBluetoothEmptyState(PairedBluetoothDevices, "No paired Bluetooth devices.");
        foreach (var device in paired)
            PairedBluetoothDevices.Children.Add(BluetoothRow(device));
        if (!discovered)
            return;
        if (nearby.Length == 0)
            AddBluetoothEmptyState(NearbyBluetoothDevices, "No nearby devices found. Check pairing mode and try again.");
        foreach (var device in nearby)
            NearbyBluetoothDevices.Children.Add(BluetoothRow(device));
    }

    private static void AddBluetoothEmptyState(Panel panel, string message) =>
        panel.Children.Add(new TextBlock { Text = message, TextWrapping = TextWrapping.Wrap, Foreground = ThemeBrush("HeliosMuted") });

    private Grid BluetoothRow(BluetoothDeviceRow device)
    {
        var row = new Grid { ColumnSpacing = 12, Padding = new Thickness(0, 4, 0, 4) };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var title = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Spacing = 2 };
        title.Children.Add(new TextBlock { Text = device.Name, TextWrapping = TextWrapping.Wrap });
        title.Children.Add(new TextBlock
        {
            Text = device.Connected ? "Connected" : device.Paired ? "Paired" : "Ready to pair",
            Foreground = ThemeBrush("HeliosMuted"),
            FontSize = 12,
        });
        row.Children.Add(title);
        if (device.Connected)
            return row;

        var action = new Button
        {
            Content = device.Paired ? "Connect in Windows" : "Pair",
            Style = AppResources.Get<Style>("HeliosPill"),
            VerticalAlignment = VerticalAlignment.Center,
        };
        AutomationProperties.SetName(action, device.Paired ? $"Connect {device.Name} in Windows" : $"Pair {device.Name}");
        action.Click += async (_, _) =>
        {
            if (device.Paired)
                OpenSystemSurface("ms-settings:bluetooth", "Windows Bluetooth settings");
            else
                await PairBluetoothAsync(device);
        };
        Grid.SetColumn(action, 1);
        row.Children.Add(action);
        return row;
    }

    private string HandOffPairing(BluetoothDeviceRow device)
    {
        OpenSystemSurface("ms-settings:bluetooth", "Windows Bluetooth settings");
        return $"{device.Name} needs Windows to finish pairing. Choose Add device in Windows Bluetooth settings.";
    }

    private async Task PairBluetoothAsync(BluetoothDeviceRow device)
    {
        if (!BluetoothPageOpen || _bluetoothPairing || _bluetoothScan is not null)
            return;
        _bluetoothPairing = true;
        BluetoothProgress.IsActive = true;
        BluetoothStatus.Text = $"Pairing {device.Name}… Follow any prompts from Windows.";
        string message;
        try
        {
            var result = await device.Device.Pairing.PairAsync();
            message = result.Status switch
            {
                DevicePairingResultStatus.Paired or DevicePairingResultStatus.AlreadyPaired => $"{device.Name} is paired.",
                DevicePairingResultStatus.PairingCanceled => $"Pairing {device.Name} was canceled.",
                // Devices that need a PIN or a passkey need Windows' own pairing prompt.
                DevicePairingResultStatus.RequiredHandlerNotRegistered or DevicePairingResultStatus.AuthenticationNotAllowed
                    or DevicePairingResultStatus.AuthenticationFailure =>
                    HandOffPairing(device),
                _ => $"Windows could not pair {device.Name}. Check pairing mode or use Windows Bluetooth settings.",
            };
        }
        catch (Exception error) when (IsLocalError(error) || error is OperationCanceledException)
        {
            message = $"Windows could not pair {device.Name}. Open Windows Bluetooth settings to try again.";
            System.Diagnostics.Debug.WriteLine(error);
        }
        finally
        {
            _bluetoothPairing = false;
            BluetoothProgress.IsActive = false;
        }
        if (BluetoothPageOpen)
        {
            ScanBluetoothButton.Focus(FocusState.Programmatic);
            await RefreshBluetoothAsync(pairingMessage: message);
        }
    }
}
