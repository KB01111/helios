using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;

namespace Helios_Launcher;

/// <summary>
/// HDR in Settings > Display, and switching to HDR for games. Windows applies Auto HDR to DirectX 11 and 12 games only
/// while the display is in HDR, so with "Switch to HDR while a game runs" on, Helios turns HDR on just before a game
/// starts and back off once it has ended, like a console that switches modes for HDR content. Helios only turns off
/// HDR that it turned on itself.
/// </summary>
public sealed partial class Dashboard
{
    /// <summary>True while HDR is on because Helios turned it on for the current game.</summary>
    private bool _hdrForGame;

    /// <summary>
    /// A game is starting or underway: its process is alive, or it has not been identified yet but is in front or was
    /// launched in the last minute and a half (launchers like Steam take a while to bring the game up).
    /// </summary>
    private bool GameRunning => _launching || _session is { } session && (_sessionProcess is { } process
        ? !HasExited(process)
        : !_windowActive || Environment.TickCount64 - session.LaunchTick < 90_000);

    /// <summary>Back in Helios with no game left running: give the desktop its SDR mode back.</summary>
    private void CheckGameHdr()
    {
        if (_hdrForGame && !GameRunning)
            _ = LeaveGameHdrAsync();
    }

    private async Task EnterGameHdrAsync()
    {
        if (!_preferences.HdrForGames || _hdrForGame)
            return;
        var state = await Task.Run(HdrDisplay.Read);
        if (!state.Supported || state.On)
            return; // Nothing to do, and HDR the player turned on stays theirs.
        int changed = await Task.Run(() => HdrDisplay.Set(true));
        _hdrForGame = changed > 0;
        Log($"hdr on for game displays={changed}");
    }

    private async Task LeaveGameHdrAsync()
    {
        if (!_hdrForGame)
            return;
        _hdrForGame = false;
        int changed = await Task.Run(() => HdrDisplay.Set(false));
        Log($"hdr restored displays={changed}");
        RenderHdr();
    }

    private void Log(string message) =>
        DiagnosticsLog.Append(Path.Combine(_window.DataDirectory, "activation.log"), $"{DateTimeOffset.UtcNow:O} {message}");

    private void RenderHdr()
    {
        var state = HdrDisplay.Read();
        bool auto = HdrDisplay.AutoHdrEnabled();
        bool wasRendering = _renderingPreferences;
        _renderingPreferences = true;
        HdrToggle.IsEnabled = state.Supported;
        HdrToggle.IsOn = state.On;
        HdrGamesToggle.IsEnabled = state.Supported;
        HdrBlackToggle.IsEnabled = state.Supported;
        _renderingPreferences = wasRendering;
        HdrMessage.Text = HdrSettings.Describe(state.Supported, state.On, auto, state.SdrWhiteNits, _preferences.HdrForGames)
            + (_hdrBlackLevel?.Active == true ? " Helios's dark tones are corrected to look as they would on an SDR display." : string.Empty);
    }

    private async void HdrToggled(object sender, RoutedEventArgs args)
    {
        if (_renderingPreferences)
            return;
        bool on = HdrToggle.IsOn;
        PlayMenuSound(MenuCue.Confirm);
        _hdrForGame = false; // The player chose; Helios no longer owns the mode.
        await Task.Run(() => HdrDisplay.Set(on));
        RenderHdr();
    }

    private void OpenHdrClicked(object sender, RoutedEventArgs args) => OpenSystemSurface("ms-settings:display-hdr", "HDR settings");
}
