using System.Diagnostics;
using System.Globalization;
using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private const string AutoUpdateCheckSetting = "autoUpdateCheck";
    private const string LastUpdateCheckSetting = "lastUpdateCheck";
    private readonly CancellationTokenSource _updateCancellation = new();
    private HeliosUpdates.CheckResult? _update;
    private bool _updateBusy;
    private bool _loadingUpdatePreference;
    private bool _autoUpdateCheck;
    private DateTimeOffset _lastUpdateCheck;

    private void LoadUpdateSettings(IReadOnlyDictionary<string, string> settings)
    {
        _loadingUpdatePreference = true;
        _autoUpdateCheck = settings.GetValueOrDefault(AutoUpdateCheckSetting) == "true";
        AutoUpdateCheckToggle.IsOn = _autoUpdateCheck;
        AutoUpdateCheckToggle.IsEnabled = !Inspection.Enabled;
        CheckUpdateButton.IsEnabled = !Inspection.Enabled;
        DateTimeOffset.TryParse(settings.GetValueOrDefault(LastUpdateCheckSetting), CultureInfo.InvariantCulture,
            DateTimeStyles.None, out _lastUpdateCheck);
        _loadingUpdatePreference = false;
        MaybeCheckUpdates();
    }

    private async void AutoUpdateCheckChanged(object sender, RoutedEventArgs args)
    {
        if (_loadingUpdatePreference || _store is not { } store || _closed || Inspection.Enabled)
            return;
        AutoUpdateCheckToggle.IsEnabled = false;
        bool enabled = AutoUpdateCheckToggle.IsOn;
        try
        {
            if (await SaveSettingAsync(store, AutoUpdateCheckSetting, enabled ? "true" : "false", "automatic update checks"))
                _autoUpdateCheck = enabled;
            if (_closed)
                return;
            _loadingUpdatePreference = true;
            AutoUpdateCheckToggle.IsOn = _autoUpdateCheck;
            _loadingUpdatePreference = false;
            MaybeCheckUpdates();
        }
        finally
        {
            if (!_closed)
                AutoUpdateCheckToggle.IsEnabled = true;
        }
    }

    private void MaybeCheckUpdates()
    {
        // No resident updater, background timer, download or installation. Check once per 12-hour window only when the
        // hub opens (or its About page opens), and persist the attempt across hub restarts. Reserved attempts consume
        // the window even on network failure, preventing retry storms. Manual checks bypass this timing gate.
        DateTimeOffset now = DateTimeOffset.UtcNow;
        if (_autoUpdateCheck && !_updateBusy && _ready && !_closed && !Inspection.Enabled
            && UpdateCheckPolicy.AutomaticCheckDue(now, _lastUpdateCheck))
            _ = CheckUpdatesAsync(automatic: true);
    }

    private async void CheckUpdateClicked(object sender, RoutedEventArgs args) => await CheckUpdatesAsync(automatic: false);

    private async Task CheckUpdatesAsync(bool automatic)
    {
        if (_updateBusy || _closed || Inspection.Enabled || _store is not { } store)
            return;
        _updateBusy = true;
        _update = null;
        UpdateMessage.Text = "Checking your installed release channel…";
        RenderUpdateButtons();
        string persistenceWarning = string.Empty;
        bool reserved = false;
        try
        {
            // Even a refused reservation suppresses retries in this hub session; across restarts an automatic network
            // check is permitted only after durable reservation. Manual checks remain explicit and usable.
            _lastUpdateCheck = DateTimeOffset.UtcNow;
            var admission = await UpdateCheckPolicy.ReserveAsync(_lastUpdateCheck, automatic,
                timestamp => SaveSettingAsync(store, LastUpdateCheckSetting, timestamp, "last update check"));
            if (_closed)
                return;
            if (!admission.MayCheck)
            {
                UpdateMessage.Text = "Automatic update check skipped because its timestamp could not be saved. Check manually or reopen Settings after storage recovers.";
                return;
            }
            reserved = admission.Persisted;
            if (!admission.Persisted)
                persistenceWarning = " The manual check time could not be saved; automatic checks may retry after Settings reopens.";
            _update = await HeliosUpdates.CheckAsync(_updateCancellation.Token);
            if (_closed)
                return;
            string stream = _update.Preview ? "Preview" : "Stable";
            string variant = _update.Current.Xbox ? "Xbox" : "Desktop";
            if (_update.Offer is not { } offer)
                UpdateMessage.Text = _update.Preview
                    ? $"No newer matching Preview was found in the 30 latest GitHub releases (installed Helios {_update.Current.Version.ToString(3)} · {variant})."
                    : $"Helios {_update.Current.Version.ToString(3)} has no newer published release in its stream ({stream} · {variant}).";
            else if (_update.Current.StableFeedRegistered)
                UpdateMessage.Text = $"Helios {offer.Version.ToString(3)} is available (Stable · Desktop). Windows manages this copy through its registered App Installer feed. Close and reopen Helios after Windows applies the update, or use the official release instructions. Direct installation is disabled to preserve the feed.";
            else if (_update.Current.SignerThumbprint is null)
                UpdateMessage.Text = $"Helios {offer.Version.ToString(3)} is available ({stream} · {variant}), but the installed package's signing certificate could not be read or verified. Direct installation is disabled. Use the official release instructions; Helios will not import or trust a new certificate.";
            else if (_update.Metadata is not { CanInstall: true })
                UpdateMessage.Text = $"Helios {offer.Version.ToString(3)} is available ({stream} · {variant}), but its signing certificate is not eligible for in-place updates. Use the official release instructions. Helios will not import or trust a new certificate.";
            else
                UpdateMessage.Text = $"Helios {offer.Version.ToString(3)} is available ({stream} · {variant}). Save your work and return to Windows before installing. Windows will verify the signature and defer registration until Helios is no longer in use.";
            UpdateMessage.Text += persistenceWarning;
        }
        catch (Exception error)
        {
            // WinRT deployment/network/JSON/XML and unpackaged developer builds fail here without leaving an old offer active.
            _update = null;
            if (!_closed)
                UpdateMessage.Text = $"Could not check for updates: {error.Message}" + persistenceWarning
                    + (automatic && reserved ? " The reserved automatic check consumes the 12-hour window even after failure. Select Check for updates to retry now." : string.Empty);
        }
        finally
        {
            _updateBusy = false;
            if (!_closed)
                RenderUpdateButtons();
        }
    }

    private bool SafeToStageUpdate()
    {
        // Only stage on a normal desktop; a disconnect from the shell IPC is not enough to prove the shell exited.
        // This is a snapshot, not an exclusion lock: Windows deferred registration and no forced shutdown protect
        // running package processes if the shell or guard starts after the final check.
        if (_closed || Inspection.Enabled || !_ready || InHeliosMode || _switchingXboxMode || _leavingHeliosMode
            || _pendingHomeRestore is not null || _replacement.Enabled || _changingReplacement || TilingActive || GameRunning
            || _shellLink is { IsConnected: true })
            return false;
        foreach (string processName in new[] { "helios-gpui-shell", "helios-guard" })
        {
            Process[] processes = Process.GetProcessesByName(processName);
            bool running = processes.Length > 0;
            foreach (var process in processes)
                process.Dispose();
            if (running)
                return false;
        }
        return true;
    }

    private async void InstallUpdateClicked(object sender, RoutedEventArgs args)
    {
        if (_updateBusy || _update is not { Current.StableFeedRegistered: false, Metadata.CanInstall: true } selected || _closed)
            return;
        _updateBusy = true;
        RenderUpdateButtons();
        try
        {
            if (!SafeToStageUpdate())
            {
                UpdateMessage.Text = "End any active game session, return to Windows, turn off desktop replacement and window tiling if enabled, and exit Helios Desktop (including its guard) before installing. Keep this Settings hub open.";
                return;
            }
            UpdateMessage.Text = $"Preparing Helios {selected.Offer!.Version.ToString(3)}. Windows will verify the package. Do not start a new desktop session while it is being prepared.";
            bool registered = await HeliosUpdates.InstallAsync(selected, SafeToStageUpdate, _updateCancellation.Token);
            _update = null;
            if (!_closed)
                UpdateMessage.Text = registered
                    ? "Windows reports the update is registered. Close and reopen Helios normally to confirm its version."
                    : "Windows has staged the update. Close Helios normally, then reopen it to complete registration and check the version.";
        }
        catch (Exception error)
        {
            _update = null;
            if (!_closed)
                UpdateMessage.Text = $"Update not confirmed: {error.Message} Check for updates again or use the official release instructions.";
        }
        finally
        {
            _updateBusy = false;
            if (!_closed)
                RenderUpdateButtons();
        }
    }

    private async void UpdateReleaseClicked(object sender, RoutedEventArgs args)
    {
        if (_updateBusy || _update?.Offer is not { } offer || _closed)
            return;
        try
        {
            if (!await global::Windows.System.Launcher.LaunchUriAsync(offer.ReleaseUri))
                UpdateMessage.Text = "Could not open the official release page.";
        }
        catch (Exception error)
        {
            if (!_closed)
                UpdateMessage.Text = $"Could not open the official release page: {error.Message}";
        }
    }

    private void RenderUpdateButtons()
    {
        CheckUpdateButton.IsEnabled = !_updateBusy;
        InstallUpdateButton.IsEnabled = !_updateBusy;
        InstallUpdateButton.Visibility = Visible(_update is { Current.StableFeedRegistered: false, Metadata.CanInstall: true });
        UpdateReleaseButton.IsEnabled = !_updateBusy;
        UpdateReleaseButton.Visibility = Visible(_update?.Offer is not null);
    }
}
