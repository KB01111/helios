using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private bool _updatingSettings;
    private bool _fullScreenPreferencePending;
    private bool _gamingShellActivatedWhileLoading;
    private bool _checkingRegistration;
    private bool _switchingXboxMode;
    private const string StartupId = "HeliosSignIn";

    private async Task RefreshStartupAsync()
    {
        RenderXboxMode();
        _ = RefreshXboxRegistrationAsync();
        if (_updatingSettings)
            return;
        _updatingSettings = true;
        // The toggle is the desktop preference; Xbox mode always runs full screen regardless.
        FullScreenToggle.IsOn = DesktopFullScreenPreference;
        FullScreenMessage.Visibility = Visible(XboxMode.IsActive() == true);
        try
        {
            RenderStartup(await StartupTask.GetAsync(StartupId));
        }
        catch (Exception error) when (IsLocalError(error))
        {
            StartupToggle.IsEnabled = false;
            StartupMessage.Text = "Install the MSIX package to use launch at sign-in.";
        }
        finally
        {
            _updatingSettings = false;
        }
    }

    private async Task RefreshXboxRegistrationAsync()
    {
        if (_checkingRegistration)
            return;
        _checkingRegistration = true;
        try
        {
            bool? registered = await XboxMode.IsRegisteredAsync();
            _registered = registered;
            if (!_closed)
                RenderEnvironment();
            if (!_closed)
                RegistrationState.Text = registered switch
                {
                    true => "Registered",
                    false => "Missing",
                    null => "Unknown",
                };
        }
        finally
        {
            _checkingRegistration = false;
        }
    }

    private void RenderXboxMode()
    {
        bool? active = XboxMode.IsActive();
        bool? supported = XboxMode.IsSupported();
        var home = XboxMode.ReadHome();
        bool canSet = XboxMode.CanSet();

        ModeState.Text = active switch
        {
            true => "On",
            false when supported == false => "Not available on this PC",
            false => "Off",
            null => "Not reported by this Windows build",
        };
        HomeState.Text = home.HomeDisplayName;
        SignInState.Text = home.StartupToHome switch
        {
            true => "Starts in Xbox mode",
            false => "Starts on the desktop",
            null => "Not configured",
        };
        ModeMessage.Text = home.IsHelios
            ? "Use Home or Library in Game Bar to return to Helios. Win+F11 switches between Xbox mode and the desktop."
            : home.HomeApp is null && home.ObservedAsHome
                ? "Windows has opened Helios as home before. Open Windows Settings to check the current selection."
                : "Open Windows Settings and choose Helios if the home app picker is available on this PC.";
        RenderDesktopReplacement(home, active, supported);
        ModeSwitchButton.Content = active == true ? "Return to desktop" : "Enter Xbox mode";
        ModeSwitchButton.IsEnabled = !_switchingXboxMode && (active == true || canSet);
        RenderEnvironment();
        AboutText.Text = $"Helios {AppVersion()} · {XboxMode.AppUserModelId ?? "running without package identity"}";
    }

    // ---- Use Helios instead of the Windows desktop ----

    private DesktopReplacement _replacement = DesktopReplacement.Off;
    private bool _renderingReplacement;
    private bool _changingReplacement;

    private void LoadDesktopReplacement(IReadOnlyDictionary<string, string> settings)
    {
        _replacement = DesktopReplacement.FromJson(settings.GetValueOrDefault(DesktopReplacement.SettingKey));
        RenderXboxMode();
    }

    private void RenderDesktopReplacement(GamingHomeState home, bool? active, bool? supported)
    {
        _renderingReplacement = true;
        var status = _replacement.Status(home, active, supported);
        ReplaceDesktopToggle.IsOn = _replacement.Enabled;
        ReplaceDesktopToggle.IsEnabled = !_changingReplacement && XboxMode.AppUserModelId is not null && _store is not null;
        ReplaceDesktopMessage.Text = XboxMode.AppUserModelId is null
            ? "Install the MSIX package to let Helios replace the Windows desktop."
            : DesktopReplacement.Describe(status);
        _renderingReplacement = false;
    }

    private async void ReplaceDesktopChanged(object sender, RoutedEventArgs args)
    {
        if (_renderingReplacement || _changingReplacement)
            return;
        bool enable = ReplaceDesktopToggle.IsOn;
        if (XboxMode.AppUserModelId is not { } appId || _store is not { } store)
        {
            RenderXboxMode();
            return;
        }
        _changingReplacement = true;
        ReplaceDesktopToggle.IsEnabled = false;
        try
        {
            StartupTask? task = null;
            try
            {
                task = await StartupTask.GetAsync(StartupId);
            }
            catch (Exception error) when (IsLocalError(error))
            {
                // Without the task Helios still becomes the Xbox mode home; only the desktop fallback is missing.
            }
            // A failed lookup is unknown, not off: treat it as on so this switch never claims (and later disables) it.
            bool taskOn = task is null || task.State is StartupTaskState.Enabled or StartupTaskState.EnabledByPolicy;
            var home = XboxMode.ReadHome();
            bool? supported = XboxMode.IsSupported();
            var previous = _replacement;
            if (enable && supported == false && task is null)
            {
                // Without Xbox mode the sign-in task is the whole takeover, and Windows did not hand it over.
                Status.Text = "Windows did not give Helios its sign-in task, so it cannot open Helios at sign-in on this PC.";
                return;
            }
            var change = enable
                ? DesktopReplacement.Enable(home, appId, supported, taskOn)
                : _replacement.Disable(home);
            // Turning on: the restoration record is saved before Windows changes, so a failure part-way through can
            // still be undone by turning the switch off.
            if (enable && !await TrySaveReplacementAsync(store, change.Saved))
                return;
            if (!await Task.Run(() => XboxMode.WriteHome(change.HomeApp, change.StartupToHome, change.ClearStartup, change.ClearHome)))
            {
                // The home value may have been written before a later value failed. Then the saved record is still
                // needed to put it back, so it is kept (and the switch shows on); otherwise nothing changed.
                if (enable && XboxMode.ReadHome().IsHelios && !home.IsHelios)
                    _replacement = change.Saved;
                else if (enable)
                    await TrySaveReplacementAsync(store, previous);
                Status.Text = "Windows did not accept the change. Choose the home app in Windows Xbox mode settings instead.";
                return;
            }
            _replacement = change.Saved;
            if (task is not null && change.SignInTask is { } wantTask)
            {
                if (wantTask)
                {
                    var state = await task.RequestEnableAsync();
                    if (state is not (StartupTaskState.Enabled or StartupTaskState.EnabledByPolicy))
                    {
                        // Disabled in Windows Settings (or by policy): Helios cannot turn it back on, and does not own it.
                        _replacement = _replacement with { EnabledSignInTask = false };
                        if (supported == false)
                        {
                            // Without Xbox mode the sign-in task is the whole takeover; undo the home change.
                            var undo = _replacement.Disable(XboxMode.ReadHome());
                            await Task.Run(() => XboxMode.WriteHome(undo.HomeApp, undo.StartupToHome, undo.ClearStartup, undo.ClearHome));
                            _replacement = previous;
                            await TrySaveReplacementAsync(store, previous);
                            if (!_closed)
                                Status.Text = "Turn on Helios in Windows Settings → Apps → Startup first, then try again.";
                            return;
                        }
                    }
                }
                else if (task.State == StartupTaskState.Enabled)
                {
                    task.Disable();
                }
            }
            bool saved = await TrySaveReplacementAsync(store, _replacement);
            var status = _replacement.Status(XboxMode.ReadHome(), XboxMode.IsActive(), supported);
            if (!_closed && saved)
                Status.Text = enable ? DesktopReplacement.Describe(status)
                    : "Windows will show its own desktop at the next sign-in. Helios stays installed.";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            if (!_closed)
                Status.Text = $"Could not change the desktop setting. {error.Message}";
        }
        finally
        {
            _changingReplacement = false;
            if (!_closed)
            {
                RenderXboxMode();
                _ = RefreshStartupAsync();
            }
        }
    }

    /// <summary>Saves the switch's restoration record; false (with the reason shown) when the database refused.</summary>
    private async Task<bool> TrySaveReplacementAsync(LibraryStore store, DesktopReplacement value)
    {
        await _libraryWrites.WaitAsync();
        try
        {
            await Task.Run(() => store.SetSetting(DesktopReplacement.SettingKey, value.ToJson()));
            return true;
        }
        catch (Microsoft.Data.Sqlite.SqliteException error)
        {
            if (!_closed)
                Status.Text = $"The desktop replacement setting could not be saved, so nothing was changed. {error.Message}";
            return false;
        }
        finally
        {
            _libraryWrites.Release();
        }
    }

    private static string AppVersion()
    {
        try
        {
            var version = Package.Current.Id.Version;
            return $"{version.Major}.{version.Minor}.{version.Build}";
        }
        catch (InvalidOperationException)
        {
            return "dev";
        }
    }

    private async void ModeSwitchClicked(object sender, RoutedEventArgs args) =>
        await ChangeXboxModeAsync(XboxMode.IsActive() != true);

    private async Task ChangeXboxModeAsync(bool enter)
    {
        if (_switchingXboxMode)
            return;
        _switchingXboxMode = true;
        ModeSwitchButton.IsEnabled = false;
        Status.Text = enter ? "Requesting Xbox mode…" : "Requesting the Windows desktop…";
        try
        {
            var change = Task.Run(() => XboxMode.Set(enter));
            if (await Task.WhenAny(change, Task.Delay(TimeSpan.FromSeconds(5))) != change && !_closed)
                Status.Text = "Windows is still responding. You can also switch modes with Win+F11 or Game Bar.";
            var result = await change;
            if (result == XboxMode.SetResult.AppliesAfterRestart)
                _restartRequired = true;
            if (!_closed)
                Status.Text = result switch
                {
                    XboxMode.SetResult.AppliesAfterRestart => enter
                        ? "Windows will start Xbox mode after a restart. Use Restart now in Settings → Xbox mode when you're ready."
                        : "Windows will return to the desktop after a restart. Use Restart now in Settings → Xbox mode when you're ready.",
                    XboxMode.SetResult.Declined => "Windows did not switch modes. Use Game Bar, Task View or Win+F11.",
                    _ => enter ? "Xbox mode requested." : "Windows desktop requested.",
                };
        }
        finally
        {
            _switchingXboxMode = false;
            if (!_closed)
                RenderXboxMode();
        }
    }

    private void RenderStartup(StartupTask task)
    {
        StartupToggle.IsOn = task.State is StartupTaskState.Enabled or StartupTaskState.EnabledByPolicy;
        StartupToggle.IsEnabled = task.State is StartupTaskState.Enabled or StartupTaskState.Disabled;
        StartupMessage.Text = task.State switch
        {
            StartupTaskState.DisabledByUser => "Helios was turned off in Windows Startup settings. Turn it back on there.",
            StartupTaskState.DisabledByPolicy or StartupTaskState.EnabledByPolicy => "Windows policy controls this startup setting.",
            _ => "Opens Helios full screen after a desktop sign-in. In Xbox mode, Windows starts Helios as the home app. "
                 + "Settings > Apps > Startup also offers Start when exiting to desktop for your other apps.",
        };
    }

    private async void StartupChanged(object sender, RoutedEventArgs args)
    {
        if (_updatingSettings)
            return;
        _updatingSettings = true;
        bool requested = StartupToggle.IsOn;
        StartupTask? task = null;
        StartupToggle.IsEnabled = false;
        try
        {
            task = await StartupTask.GetAsync(StartupId);
            if (requested)
                await task.RequestEnableAsync();
            else
                task.Disable();
            RenderStartup(task);
        }
        catch (Exception error) when (IsLocalError(error))
        {
            if (task is not null)
                RenderStartup(task);
            else
            {
                StartupToggle.IsOn = !requested;
                StartupToggle.IsEnabled = true;
            }
            StartupMessage.Text = $"Could not change startup. {error.Message}";
        }
        finally
        {
            _updatingSettings = false;
        }
    }

    /// <summary>Full screen on the desktop, as saved. Loaded once with the library so input never waits on SQLite.</summary>
    private bool DesktopFullScreenPreference { get; set; }

    private void LoadFullScreenPreference(LibraryStore store, string? savedPreference)
    {
        if (_fullScreenPreferencePending)
        {
            _fullScreenPreferencePending = false;
            SaveFullScreenPreference(store);
            return;
        }

        DesktopFullScreenPreference = savedPreference != "false";
        _window.SetFullScreen(DesktopFullScreenPreference || _launch.FromStartupTask
            || _launch.FromGamingShell || _gamingShellActivatedWhileLoading);

        bool updating = _updatingSettings;
        _updatingSettings = true;
        FullScreenToggle.IsOn = DesktopFullScreenPreference;
        _updatingSettings = updating;
    }

    private void ApplyFullScreen(bool enabled)
    {
        if (enabled != DesktopFullScreenPreference)
            PlayMenuSound(MenuCue.Confirm);
        DesktopFullScreenPreference = enabled;
        _window.SetFullScreen(enabled); // Ignored in Xbox mode, which stays full screen.
        if (_store is { } store)
            SaveFullScreenPreference(store);
        else
            _fullScreenPreferencePending = true;
    }

    private void SaveFullScreenPreference(LibraryStore store) =>
        _ = SaveSettingAsync(store, "fullScreen", DesktopFullScreenPreference ? "true" : "false", "display setting");

    private void FullScreenChanged(object sender, RoutedEventArgs args)
    {
        if (!_updatingSettings)
            ApplyFullScreen(FullScreenToggle.IsOn);
    }

    private void OpenModeClicked(object sender, RoutedEventArgs args) => OpenSystemSurface("ms-settings:gaming-fullscreen", "Windows settings");
    private void OpenStartupClicked(object sender, RoutedEventArgs args) => OpenSystemSurface("ms-settings:startupapps", "Windows settings");

    private void OpenWindowsSettingsClicked(object sender, RoutedEventArgs args)
    {
        if (sender is Button { Tag: string uri })
            OpenSystemSurface(uri, "Windows Settings");
    }

    private void OpenSystemSurface(string uri, string name)
    {
        try
        {
            GameLaunch.Open(uri);
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not open {name}. {error.Message}";
        }
    }
}
