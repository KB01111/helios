using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;

namespace Helios_Launcher;

/// <summary>
/// Helios mode: from Helios on the Windows desktop, one switch (the bar's Helios mode button, Ctrl+Shift+M, the
/// palette or Settings → Gaming Mode) replaces the Windows UI with Helios. Where Windows has Xbox mode, Helios becomes its
/// home for the session and asks Windows for it, so Explorer's taskbar and desktop really go away and Windows applies
/// its background-process limits; elsewhere Helios covers the screen as the shell. Return to Windows undoes exactly
/// that, whichever way Xbox mode ends (Helios's button, Win+F11, Game Bar), and Helios steps aside: windowed,
/// minimized and in efficiency mode. <see cref="HeliosModeSession"/> plans every step; this file applies it.
/// </summary>
public sealed partial class Dashboard
{
    private HeliosModeSession _heliosMode = HeliosModeSession.Off;
    private HeliosModeSession? _pendingHomeRestore;
    private bool _xboxModeWasActive;
    private bool _leavingHeliosMode;
    private bool _taskbarRestoreHooked;

    /// <summary>Helios replaces the Windows UI right now: Xbox mode (with any home), or Helios mode covering the screen.</summary>
    private bool InHeliosMode => XboxMode.IsActive() == true || _heliosMode.Active;

    /// <summary>After the desktop replacement has loaded: undoes a session a crash or a restart left behind.</summary>
    private void LoadHeliosMode(IReadOnlyDictionary<string, string> settings)
    {
        if (Inspection.Enabled)
        {
            // An inspection process never owns the user's taskbar or gaming home.
            UpdateXboxChrome();
            return;
        }
        _heliosMode = HeliosModeSession.FromJson(settings.GetValueOrDefault(HeliosModeSession.SettingKey));
        // A taskbar guard that was killed along with Helios leaves its record behind; finish what it started.
        ExplorerTaskbar.RecoverAbandoned();
        bool stale = _heliosMode.IsStale(XboxMode.IsActive(), _launch.FromGamingShell);
        bool coverAtSignIn = _replacement.Enabled && _launch.FromStartupTask && XboxMode.IsSupported() == false;
        if (stale || (coverAtSignIn && !_heliosMode.Active))
            _ = InitializeHeliosModeAsync(stale, coverAtSignIn);
        UpdateXboxChrome();
    }

    private async Task InitializeHeliosModeAsync(bool stale, bool coverAtSignIn)
    {
        if (stale)
            await FinishLeavingHeliosModeAsync(stepAside: false, recoverStale: true); // Opened on the desktop on purpose: stay in front.
        if (coverAtSignIn && !_closed && !_heliosMode.Active && _pendingHomeRestore is null)
            // "Use Helios instead of the Windows desktop" without Xbox mode: the sign-in task makes Helios the shell.
            await CoverDesktopAsync("Helios is your desktop. Return to Windows from the bar or Ctrl+Shift+M.");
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
        if (_switchingXboxMode || _leavingHeliosMode || InHeliosMode)
            return;
        _switchingXboxMode = true;
        RenderModeSwitch();
        try
        {
            // Retry an incomplete restoration before another session can replace its recovery record.
            if (_pendingHomeRestore is not null)
            {
                await FinishLeavingHeliosModeAsync(stepAside: false);
                if (_pendingHomeRestore is not null)
                    return;
            }
            string? appId = XboxMode.AppUserModelId;
            var (home, supported, canSet) = await Task.Run(() => (XboxMode.ReadHome(), XboxMode.IsSupported(), XboxMode.CanSet()));
            var change = HeliosModeSession.Enter(home, appId, supported, canSet);
            if (change.Route == HeliosModeRoute.FullScreen)
            {
                await CoverDesktopAsync(supported == false
                    ? "Helios Gaming Mode is on. This PC has no Xbox mode, so Helios covers the Windows desktop."
                    : "Helios Gaming Mode is on. Windows would not switch to Xbox mode, so Helios covers the Windows desktop.");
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
            Status.Text = "Switching to Helios Gaming Mode…";
            switch (await SetXboxModeAsync(true))
            {
                case XboxMode.SetResult.Done:
                    Status.Text = "Helios Gaming Mode is on. Return to Windows from the bar, Ctrl+Shift+M or Win+F11.";
                    // Windows' change notification normally does this; without one, nothing else will.
                    if (!XboxMode.Notifies)
                        XboxModeChanged();
                    break;
                case XboxMode.SetResult.AppliesAfterRestart:
                    // Windows takes over Xbox mode at the next restart, with Helios as home. Until then, cover the desktop.
                    _restartRequired = true;
                    _window.SetFullScreen(true);
                    HideTaskbar();
                    Status.Text = "Windows switches to Xbox mode after a restart. Until then Helios covers the desktop.";
                    break;
                default:
                    var session = _heliosMode;
                    bool restored = await RestoreHomeAsync(session);
                    await CoverDesktopAsync(restored
                        ? "Windows did not switch to Xbox mode, so Helios covers the Windows desktop instead."
                        : "Helios covers the Windows desktop. Windows did not restore the previous Xbox mode home.",
                        restored ? null : session);
                    break;
            }
        }
        catch (Exception error) when (IsLocalError(error))
        {
            if (!_closed)
                Status.Text = $"Could not switch to Helios Gaming Mode. {error.Message}";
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

    /// <summary>The way in without Xbox mode: Helios full screen as the shell.</summary>
    private async Task CoverDesktopAsync(string message, HeliosModeSession? recovery = null)
    {
        var session = (recovery ?? new HeliosModeSession(true)) with { Route = HeliosModeRoute.FullScreen };
        _heliosMode = session;
        bool saved = await SaveHeliosModeAsync(session);
        if (_closed || !_heliosMode.Active)
            return; // Return to Windows ran during the save; it already restored the taskbar.
        _window.SetFullScreen(true);
        if (saved)
            HideTaskbar();
        else
            UpdateAltTabHook(); // Helios mode stays active when the recovery record is not saved.
        if (!_closed)
            Status.Text = saved ? message : $"{message} Explorer's taskbar stays visible because Helios could not save the recovery record.";
    }

    /// <summary>
    /// Without Xbox mode, Explorer's taskbar would still sit over apps opened from Helios: hide it for the session.
    /// Every way out of Helios mode shows it again, and so does closing Helios.
    /// </summary>
    private void HideTaskbar()
    {
        if (_closed)
            return;
        if (!_taskbarRestoreHooked)
        {
            _taskbarRestoreHooked = true;
            _window.Closed += (_, _) => ExplorerTaskbar.Restore();
            ExplorerTaskbar.GuardStopped += reaction =>
            {
                // Helios Recovery (Start, helios-recover, or Helios Desktop's Return to Windows) asked for Windows back.
                if (reaction == GuardStopReaction.LeaveHeliosMode)
                    DispatcherQueue.TryEnqueue(() =>
                    {
                        if (!_closed && InHeliosMode)
                            _ = LeaveHeliosModeAsync();
                    });
            };
        }
        ExplorerTaskbar.Hide();
        UpdateAltTabHook(); // Alt+Tab opens the Helios switcher for the session.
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
                Status.Text = "Windows returns to the desktop after a restart. Use Restart now in Settings → Gaming Mode.";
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
    /// then restores the home off the UI thread. Failed restoration stays available for retry.
    /// </summary>
    private async Task FinishLeavingHeliosModeAsync(bool stepAside, bool recoverStale = false)
    {
        if (_leavingHeliosMode)
            return;
        var session = _pendingHomeRestore ?? _heliosMode;
        // The taskbar first, so it is in front when Helios steps aside. Only stale-session crash recovery sweeps
        // taskbars hidden by a previous process (including AppliesAfterRestart); normal exit restores only HiddenBars.
        ExplorerTaskbar.Restore(any: recoverStale && session.Active);
        if (stepAside)
            _window.StepAside();
        _heliosMode = HeliosModeSession.Off;
        UpdateXboxChrome();
        if (!_closed)
            UpdateAltTabHook(); // Alt+Tab is Windows' again.
        if (!session.Active)
            return;
        _leavingHeliosMode = true;
        try
        {
            _pendingHomeRestore = session;
            if (!await RestoreHomeAsync(session))
            {
                if (!_closed)
                    Status.Text = "Windows did not restore the previous Xbox mode home. Helios will retry the next time it starts or you switch modes.";
                return;
            }
            _pendingHomeRestore = null;
            if (await SaveHeliosModeAsync(HeliosModeSession.Off) && !_closed && stepAside)
                Status.Text = "Back on the Windows desktop. Ctrl+Shift+M or Gaming Mode switches back.";
        }
        finally
        {
            _leavingHeliosMode = false;
            if (!_closed)
                RenderModeSwitch();
        }
    }

    private async Task<bool> RestoreHomeAsync(HeliosModeSession session)
    {
        bool replacement = _replacement.Enabled;
        return await Task.Run(() =>
        {
            var leave = session.Leave(XboxMode.ReadHome(), replacement);
            if (leave.HomeApp is null && !leave.ClearHome)
                return true;
            if (!XboxMode.WriteHome(leave.HomeApp, null, false, leave.ClearHome))
                return false;
            DiagnosticsLog.Append(Path.Combine(_window.DataDirectory, "activation.log"),
                $"{DateTimeOffset.UtcNow:O} heliosMode=leave route={session.Route} restoredHome={leave.HomeApp ?? "unset"}");
            return true;
        });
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
        {
            _heliosMode = _heliosMode with { Route = HeliosModeRoute.XboxMode }; // Xbox mode now carries the session.
            ExplorerTaskbar.Restore(); // Xbox mode removes Explorer's shell itself, and brings it back when it ends.
        }
    }

    private async Task<bool> SaveHeliosModeAsync(HeliosModeSession value)
    {
        if (_store is not { } store)
        {
            // The library has not loaded yet: an active session needs a saved recovery record before changing Windows.
            if (value.ChangedHome && !_closed)
                Status.Text = "Helios is still starting. Try Helios Gaming Mode again in a moment.";
            return !value.Active;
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
                Status.Text = $"Helios Gaming Mode could not be saved. {error.Message}";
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
        ModeSwitchButton.Content = helios ? "Return to Windows" : "Enter Helios Gaming Mode";
        ModeSwitchButton.IsEnabled = !_switchingXboxMode && !_leavingHeliosMode;
        HeliosModeButton.IsEnabled = ModeSwitchButton.IsEnabled;
        ExitButton.IsEnabled = !helios || ModeSwitchButton.IsEnabled;
    }
}
