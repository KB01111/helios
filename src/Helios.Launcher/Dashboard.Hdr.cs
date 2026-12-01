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
    // Native HDR operations share one queue, including the player's choices and the last restore on close.
    private Task _hdrWork = Task.CompletedTask;
    private volatile HdrDisplay.Target[] _hdrForGame = [];
    private int _hdrChoice;

    /// <summary>A game is starting, or its session is still active.</summary>
    private bool GameRunning => _launching || _session is { } session && (_manualSession is not null
        || (_sessionProcess is { } process
            ? !HasExited(process)
            : !_windowActive || Environment.TickCount64 - session.LaunchTick < 90_000));

    private void CheckGameHdr()
    {
        if (!_closed && _hdrForGame.Length > 0 && _hdrWork.IsCompleted && !GameRunning)
            _ = LeaveGameHdrAsync();
    }

    private Task<T> QueueHdrWork<T>(Func<T> work)
    {
        var next = _hdrWork.ContinueWith(_ => work(), CancellationToken.None, TaskContinuationOptions.None, TaskScheduler.Default);
        _hdrWork = next;
        return next;
    }

    private async Task<bool> EnterGameHdrAsync()
    {
        int choice = _hdrChoice;
        bool enabled = _preferences.HdrForGames;
        // Joining the queue ensures a previous restore has completed before Set reads any display state.
        bool acquired = await QueueHdrWork(() =>
        {
            if (!enabled || _hdrForGame.Length > 0 || choice != Volatile.Read(ref _hdrChoice))
                return false;
            var changed = HdrDisplay.Set(true);
            if (choice != Volatile.Read(ref _hdrChoice))
                return false; // A newer player choice is queued and owns the mode.
            _hdrForGame = changed;
            Log($"hdr on for game displays={changed.Length}");
            return changed.Length > 0;
        });
        return acquired && choice == _hdrChoice;
    }

    private async Task LeaveGameHdrAsync()
    {
        await QueueHdrWork(RestoreGameHdr);
        if (!_closed)
            RenderHdr();
    }

    private int RestoreGameHdr()
    {
        int owned = _hdrForGame.Length;
        if (owned == 0)
            return 0;
        _hdrForGame = HdrDisplay.Restore(_hdrForGame);
        int restored = owned - _hdrForGame.Length;
        Log($"hdr restored displays={restored} pending={_hdrForGame.Length}");
        return restored;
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
        Interlocked.Increment(ref _hdrChoice);
        await QueueHdrWork(() =>
        {
            _hdrForGame = []; // The player chose; Helios no longer owns the mode.
            return HdrDisplay.Set(on);
        });
        if (!_closed)
            RenderHdr();
    }

    private void OpenHdrClicked(object sender, RoutedEventArgs args) => OpenSystemSurface("ms-settings:display-hdr", "HDR settings");
}
