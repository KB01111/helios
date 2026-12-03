using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;

namespace Helios_Launcher;

/// <summary>
/// Helios mode: from Helios on the Windows desktop, one switch (the bar's Helios mode button, Ctrl+Shift+M, the
/// palette or Settings → Xbox mode) replaces the Windows UI with Helios. Where Windows has Xbox mode, Helios becomes its
/// home for the session and asks Windows for it, so Explorer's taskbar and desktop really go away and Windows applies
/// its background-process limits; elsewhere Helios covers the screen as the shell. Return to Windows undoes exactly
/// that, whichever way Xbox mode ends (Helios's button, Win+F11, Game Bar), and Helios steps aside: windowed,
/// minimized and in efficiency mode. <see cref="HeliosModeSession"/> plans every step; this file applies it.
/// </summary>
public sealed partial class Dashboard
{
    private HeliosModeSession _heliosMode = HeliosModeSession.Off;
    private bool _xboxModeWasActive;
    private bool _leavingHeliosMode;

    /// <summary>Helios replaces the Windows UI right now: Xbox mode (with any home), or Helios mode covering the screen.</summary>
    private bool InHeliosMode => XboxMode.IsActive() == true || _heliosMode.Active;

    /// <summary>After the desktop replacement has loaded: undoes a session a crash or a restart left behind.</summary>
    private void LoadHeliosMode(IReadOnlyDictionary<string, string> settings)
    {
        _heliosMode = HeliosModeSession.FromJson(settings.GetValueOrDefault(HeliosModeSession.SettingKey));
        if (_heliosMode.IsStale(XboxMode.IsActive(), _launch.FromGamingShell))
            _ = FinishLeavingHeliosModeAsync(stepAside: false); // Opened on the desktop on purpose: stay in front.
        UpdateXboxChrome();
    }

    private async void HeliosModeClicked(object sender, RoutedEventArgs args) => await ToggleHeliosModeAsync();

    private async void HeliosModeShortcutInvoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        await ToggleHeliosModeAsync();
    }

    private Task ToggleHeliosModeAsync() => InHeliosMode ? LeaveHeliosModeAsync() : EnterHeliosModeAsync();

    private async Task EnterHeliosModeAsync()
    {
        if (_switchingXboxMode || InHeliosMode)
            return;
        _switchingXboxMode = true;
        RenderModeSwitch();
        try
        {
            string? appId = XboxMode.AppUserModelId;
            var (home, supported, canSet) = await Task.Run(() => (XboxMode.ReadHome(), XboxMode.IsSupported(), XboxMode.CanSet()));
            var change = HeliosModeSession.Enter(home, appId, supported, canSet);
            if (change.Route == HeliosModeRoute.FullScreen)
            {
                await CoverDesktopAsync(supported == false
                    ? "Helios mode is on. This PC has no Xbox mode, so Helios covers the Windows desktop."
                    : "Helios mode is on. Windows would not switch to Xbox mode, so Helios covers the Windows desktop.");
                return;
            }
            if (change.Saved.ChangedHome)
            {
                // Saved before Windows changes, so a crash part-way through still puts the home back at the next start.
                if (!await SaveHeliosModeAsync(change.Saved))
                    return;
                if (!await Task.Run(() => XboxMode.WriteHome(change.HomeApp, null, false, change.ClearHome)))
                {
                    await SaveHeliosModeAsync(HeliosModeSession.Off);
                    await CoverDesktopAsync("Windows did not let Helios become the Xbox mode home, so Helios covers the desktop instead.");
                    return;
                }
            }
            else if (!await SaveHeliosModeAsync(change.Saved))
            {
                return;
            }
            _heliosMode = change.Saved;
            Status.Text = "Switching to Helios mode…";
            switch (await SetXboxModeAsync(true))
            {
                case XboxMode.SetResult.Done:
                    Status.Text = "Helios mode is on. Return to Windows from the bar, Ctrl+Shift+M or Win+F11.";
                    // Windows' change notification normally does this; without one, nothing else will.
                    if (!XboxMode.Notifies)
                        XboxModeChanged();
                    break;
                case XboxMode.SetResult.AppliesAfterRestart:
                    // Windows takes over Xbox mode at the next restart, with Helios as home. Until then, cover the desktop.
                    _restartRequired = true;
                    _window.SetFullScreen(true);
                    Status.Text = "Windows switches to Xbox mode after a restart. Until then Helios covers the desktop.";
                    break;
                default:
                    await RestoreHomeAsync(_heliosMode);
                    await CoverDesktopAsync("Windows did not switch to Xbox mode, so Helios covers the Windows desktop instead.");
                    break;
            }
        }
        catch (Exception error) when (IsLocalError(error))
        {
            if (!_closed)
                Status.Text = $"Could not switch to Helios mode. {error.Message}";
        }
        finally
        {
            _switchingXboxMode = false;
            if (!_closed)
            {
                UpdateXboxChrome();
                RenderModeSwitch();
            }
        }
    }

    /// <summary>The way in without Xbox mode: Helios full screen as the shell, with nothing in Windows to undo.</summary>
    private async Task CoverDesktopAsync(string message)
    {
        _heliosMode = new HeliosModeSession(true, HeliosModeRoute.FullScreen);
        await SaveHeliosModeAsync(_heliosMode);
        _window.SetFullScreen(true);
        if (!_closed)
            Status.Text = message;
    }

    /// <summary>Return to Windows: leaves Xbox mode (or full screen), restores what Helios mode changed, steps aside.</summary>
    private async Task LeaveHeliosModeAsync()
    {
        if (_switchingXboxMode)
            return;
        if (PowerMenuOpen)
            ClosePowerMenu();
        if (XboxMode.IsActive() != true)
        {
            await FinishLeavingHeliosModeAsync(stepAside: true);
            return;
        }
        _switchingXboxMode = true;
        RenderModeSwitch();
        Status.Text = "Returning to Windows…";
        try
        {
            var result = await SetXboxModeAsync(false);
            if (_closed)
                return;
            if (result == XboxMode.SetResult.Declined)
                Status.Text = "Windows did not leave Xbox mode. Use Win+F11 or Game Bar.";
            else if (result == XboxMode.SetResult.AppliesAfterRestart)
            {
                // Still Xbox mode until the restart; the next start finds the session stale and restores the home.
                _restartRequired = true;
                Status.Text = "Windows returns to the desktop after a restart. Use Restart now in Settings → Xbox mode.";
            }
            else if (!XboxMode.Notifies)
                XboxModeChanged(); // Otherwise Windows' notification finishes the job, as it does for Win+F11.
        }
        finally
        {
            _switchingXboxMode = false;
            if (!_closed)
                RenderModeSwitch();
        }
    }

    /// <summary>
    /// The second half of every way out. Steps aside first, synchronously, so the shell re-renders once as a window;
    /// then restores the home off the UI thread. Safe to call twice: only the first call finds a session to undo.
    /// </summary>
    private async Task FinishLeavingHeliosModeAsync(bool stepAside)
    {
        if (stepAside)
            _window.StepAside();
        var session = _heliosMode;
        _heliosMode = HeliosModeSession.Off;
        UpdateXboxChrome();
        if (!session.Active || _leavingHeliosMode)
            return;
        _leavingHeliosMode = true;
        try
        {
            await RestoreHomeAsync(session);
            await SaveHeliosModeAsync(HeliosModeSession.Off);
            if (!_closed && stepAside)
                Status.Text = "Back on the Windows desktop. Ctrl+Shift+M or the Helios mode button switches back.";
        }
        finally
        {
            _leavingHeliosMode = false;
            if (!_closed)
                RenderModeSwitch();
        }
    }

    private async Task RestoreHomeAsync(HeliosModeSession session)
    {
        bool replacement = _replacement.Enabled;
        var change = await Task.Run(() =>
        {
            var leave = session.Leave(XboxMode.ReadHome(), replacement);
            if (leave.HomeApp is not null || leave.ClearHome)
                XboxMode.WriteHome(leave.HomeApp, null, false, leave.ClearHome);
            return leave;
        });
        if (change.HomeApp is not null || change.ClearHome)
            DiagnosticsLog.Append(Path.Combine(_window.DataDirectory, "activation.log"),
                $"{DateTimeOffset.UtcNow:O} heliosMode=leave route={session.Route} restoredHome={change.HomeApp ?? "unset"}");
    }

    /// <summary>Asks Windows to enter or leave Xbox mode off the UI thread, and says so when Windows is slow to answer.</summary>
    private async Task<XboxMode.SetResult> SetXboxModeAsync(bool enter)
    {
        var change = Task.Run(() => XboxMode.Set(enter));
        if (await Task.WhenAny(change, Task.Delay(TimeSpan.FromSeconds(5))) != change && !_closed)
            Status.Text = "Windows is still responding. You can also switch with Win+F11 or Game Bar.";
        return await change;
    }

    /// <summary>Windows entered or left Xbox mode: by Helios, Win+F11, Game Bar or a restart.</summary>
    private void OnXboxModeTransition(bool active)
    {
        bool left = _xboxModeWasActive && !active;
        _xboxModeWasActive = active;
        if (left)
        {
            _ = FinishLeavingHeliosModeAsync(stepAside: true);
            return;
        }
        if (active && _heliosMode is { Active: true, Route: HeliosModeRoute.FullScreen })
            _heliosMode = _heliosMode with { Route = HeliosModeRoute.XboxMode }; // Xbox mode now carries the session.
    }

    private async Task<bool> SaveHeliosModeAsync(HeliosModeSession value)
    {
        if (_store is not { } store)
        {
            // The library has not loaded yet: only a session that changed Windows needs a record to undo it.
            if (value.ChangedHome && !_closed)
                Status.Text = "Helios is still starting. Try Helios mode again in a moment.";
            return !value.ChangedHome;
        }
        await _libraryWrites.WaitAsync();
        try
        {
            await Task.Run(() => store.SetSetting(HeliosModeSession.SettingKey, value.ToJson()));
            return true;
        }
        catch (Microsoft.Data.Sqlite.SqliteException error)
        {
            if (!_closed)
                Status.Text = $"Helios mode could not be saved, so nothing was changed. {error.Message}";
            return false;
        }
        finally
        {
            _libraryWrites.Release();
        }
    }

    private void RenderModeSwitch()
    {
        bool helios = InHeliosMode;
        ModeSwitchButton.Content = helios ? "Return to Windows" : "Enter Helios mode";
        ModeSwitchButton.IsEnabled = !_switchingXboxMode && !_leavingHeliosMode;
        HeliosModeButton.IsEnabled = ModeSwitchButton.IsEnabled;
        ExitButton.IsEnabled = !helios || ModeSwitchButton.IsEnabled;
    }
}
