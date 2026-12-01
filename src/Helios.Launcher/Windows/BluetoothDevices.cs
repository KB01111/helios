using Windows.Devices.Bluetooth;
using Windows.Devices.Enumeration;
using Windows.Devices.Radios;

namespace Helios_Launcher.Windows;

internal sealed record BluetoothDeviceRow(string Name, DeviceInformation Device, bool Paired, bool Connected);
internal sealed record BluetoothSnapshot(bool HasAdapter, RadioState? Radio, IReadOnlyList<BluetoothDeviceRow> Devices);

internal static class BluetoothDevices
{
    private const string Connected = "System.Devices.Aep.IsConnected";
    private const string Container = "System.Devices.Aep.ContainerId";
    private const string Address = "System.Devices.Aep.DeviceAddress";
    private static readonly string[] Properties = [Connected, Container, Address];

    internal static async Task<BluetoothSnapshot> ReadAsync(bool discover, CancellationToken cancellation)
    {
        var adapter = await BluetoothAdapter.GetDefaultAsync().AsTask(cancellation).ConfigureAwait(false);
        if (adapter is null)
            return new(false, null, []);

        var radio = await adapter.GetRadioAsync().AsTask(cancellation).ConfigureAwait(false);
        if (radio?.State is RadioState.Off or RadioState.Disabled)
            return new(true, radio.State, []);

        var queries = new List<Task<DeviceInformation[]>>();
        if (adapter.IsClassicSupported)
        {
            queries.Add(ReadPairedAsync(BluetoothDevice.GetDeviceSelectorFromPairingState(true), cancellation));
            if (discover)
                queries.Add(DiscoverAsync(BluetoothDevice.GetDeviceSelectorFromPairingState(false), cancellation));
        }
        if (adapter.IsLowEnergySupported)
        {
            queries.Add(ReadPairedAsync(BluetoothLEDevice.GetDeviceSelectorFromPairingState(true), cancellation));
            if (discover)
                queries.Add(DiscoverAsync(BluetoothLEDevice.GetDeviceSelectorFromPairingState(false), cancellation));
        }

        var results = await Task.WhenAll(queries).ConfigureAwait(false);
        var devices = results.SelectMany(devices => devices)
            .Where(device => device.Pairing.IsPaired || (device.Pairing.CanPair && !string.IsNullOrWhiteSpace(device.Name)))
            .GroupBy(DeviceKey, StringComparer.OrdinalIgnoreCase)
            .Select(group =>
            {
                var endpoint = group.OrderByDescending(device => device.Pairing.IsPaired)
                    .ThenByDescending(device => !string.IsNullOrWhiteSpace(device.Name)).First();
                return new BluetoothDeviceRow(
                    string.IsNullOrWhiteSpace(endpoint.Name) ? "Unnamed Bluetooth device" : endpoint.Name,
                    endpoint, endpoint.Pairing.IsPaired, group.Any(device => device.Properties.GetValueOrDefault(Connected) is true));
            })
            .OrderByDescending(device => device.Connected)
            .ThenBy(device => device.Name, StringComparer.CurrentCultureIgnoreCase)
            .ToArray();
        return new(true, radio?.State, devices);
    }

    private static async Task<DeviceInformation[]> ReadPairedAsync(string selector, CancellationToken cancellation) =>
        (await DeviceInformation.FindAllAsync(selector, Properties, DeviceInformationKind.AssociationEndpoint)
            .AsTask(cancellation).ConfigureAwait(false)).ToArray();

    private static async Task<DeviceInformation[]> DiscoverAsync(string selector, CancellationToken cancellation)
    {
        var watcher = DeviceInformation.CreateWatcher(selector, Properties, DeviceInformationKind.AssociationEndpoint);
        var devices = new Dictionary<string, DeviceInformation>(StringComparer.Ordinal);
        var gate = new object();
        bool collecting = true;
        void OnAdded(DeviceWatcher sender, DeviceInformation device)
        {
            lock (gate)
                if (collecting)
                    devices[device.Id] = device;
        }
        void OnUpdated(DeviceWatcher sender, DeviceInformationUpdate update)
        {
            lock (gate)
                if (collecting && devices.TryGetValue(update.Id, out var device))
                    device.Update(update);
        }
        void OnRemoved(DeviceWatcher sender, DeviceInformationUpdate update)
        {
            lock (gate)
                if (collecting)
                    devices.Remove(update.Id);
        }

        watcher.Added += OnAdded;
        watcher.Updated += OnUpdated;
        watcher.Removed += OnRemoved;
        try
        {
            watcher.Start();
            // End the scan on our own timer. Windows can continue enumerating unpaired endpoints indefinitely.
            await Task.Delay(TimeSpan.FromSeconds(10), cancellation).ConfigureAwait(false);
            lock (gate)
            {
                collecting = false;
                return devices.Values.ToArray();
            }
        }
        finally
        {
            lock (gate)
                collecting = false;
            watcher.Added -= OnAdded;
            watcher.Updated -= OnUpdated;
            watcher.Removed -= OnRemoved;
            if (watcher.Status is DeviceWatcherStatus.Started or DeviceWatcherStatus.EnumerationCompleted)
                watcher.Stop();
        }
    }

    private static string DeviceKey(DeviceInformation device)
    {
        if (device.Properties.GetValueOrDefault(Container) is Guid id && id != Guid.Empty)
            return id.ToString();
        return device.Properties.GetValueOrDefault(Address) is string { Length: > 0 } address ? address : device.Id;
    }
}
