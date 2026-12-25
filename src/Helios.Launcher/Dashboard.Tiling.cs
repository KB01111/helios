using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;

namespace Helios_Launcher;

/// <summary>
/// Window tiling. In Xbox mode (and on the desktop when that is turned on) app windows snap into tiles as they open:
/// Dwindle, Master and stack, or Scrolling columns. Win-key shortcuts move focus, move, resize, fill the screen and
/// float; the app switcher (ring or frames) stays the way to jump anywhere. Games, dialogs and Helios never tile, and
/// nothing moves while a game is in front.
/// </summary>
public sealed partial class Dashboard
{
    private WindowTiler? _tiler;

    private void InitializeTiling()
    {
        _tiler = new WindowTiler(DispatcherQueue)
        {
            // The game Helios launched always floats, even when it runs in a resizable window.
            IsGameProcess = process => _sessionPid == process,
        };
        if (_altTab is { } hook)
            hook.TilingKeyPressed += TilingKeyPressed;
        _tiler.SessionTaken += () =>
        {
            SyncKeyboardHook();
            RenderTilingStatus();
        };
        _window.Closed += (_, _) => _tiler.Dispose(); // Hands every window back: nothing stays parked off screen.
        ApplyTiling();
    }

    /// <summary>
    /// Tiling runs in Xbox mode (or on the desktop when chosen) once the saved preferences have loaded, never headless,
    /// asleep or after close.
    /// </summary>
    private bool TilingActive => _tiler is not null && _ready && !Inspection.Enabled && !_suspended && !_closed
        && TilingPolicy.IsActive(_preferences.Tiling, _preferences.TilingOnDesktop, XboxMode.IsActive() == true);

    /// <summary>Applies the tiling preferences and the theme accent (the focused window's border). Cheap when unchanged.</summary>
    private void ApplyTiling()
    {
        if (_tiler is not { } tiler)
            return;
        var preferences = _preferences;
        tiler.Configure(TilingActive, preferences.Layout, preferences.Gaps, preferences.FocusBorder, AccentColor());
        SyncKeyboardHook();
        RenderTilingStatus();
    }

    /// <summary>
    /// The keyboard hook runs while something needs it: Alt+Tab in Xbox mode with the setting on, or the tiling
    /// shortcuts while tiling is on. Every change to either (a setting, Xbox mode, sleep) comes through here, so turning
    /// tiling on from Settings or the palette starts the shortcuts at once.
    /// </summary>
    private void SyncKeyboardHook()
    {
        if (_altTab is not { } hook)
            return;
        // In Helios mode (Xbox mode, or Helios covering the desktop) the shell owns Alt+Tab, as Explorer would.
        bool available = !Inspection.Enabled && !_suspended && !_closed;
        bool gaming = available && InHeliosMode;
        if (gaming)
            ClaimGamingSwitcher();
        bool altTab = _altTabEnabled && gaming;
        bool tiling = _tiler?.IsActive == true;
        hook.AltTab = altTab;
        hook.TilingKeys = tiling;
        hook.SetEnabled(available && (altTab || tiling));
        if (!altTab && _switcherSession != 0)
        {
            hook.DismissSession(_switcherSession);
            _switcherSession = 0;
            _switcher?.Cancel();
        }
        if (!gaming)
            ReleaseGamingSwitcher();
    }

    /// <summary>The game Helios launched has been identified: if its window was tiled before that, it floats again.</summary>
    private void FloatGameProcess(uint process) => _tiler?.ReleaseProcess(process);

    /// <summary>Nothing moves while a game is in front; the tiles catch up when it leaves.</summary>
    private void PauseTilingFor(OverlayRoute route)
    {
        _tiler?.SetPaused(route is OverlayRoute.Game or OverlayRoute.Steam);
        _tiler?.RefreshFocus(); // Helios's own windows send no events to the tiler; the border still moves off the app.
    }

    private void TilingKeyPressed(TilingAction action, TilingWindowIdentity target)
    {
        if (action == TilingAction.Switcher)
        {
            if (_switcher?.IsOpen != true && OpenSwitcher(controller: false))
                return;
            _switcher?.Next();
            return;
        }
        _tiler?.Handle(action, target);
    }

    private void RetileClicked(object sender, RoutedEventArgs args) => Retile();

    private void Retile()
    {
        if (_tiler?.IsActive != true)
        {
            Status.Text = "Window tiling is off. Turn it on in Settings > Window tiling.";
            return;
        }
        _tiler.Retile();
        Status.Text = _tiler.Count == 1 ? "Tiled 1 window" : $"Tiled {_tiler.Count} windows";
    }

    private void RenderTilingStatus()
    {
        if (TilingMessage is null)
            return;
        bool xbox = XboxMode.IsActive() == true;
        TilingMessage.Text = !_preferences.Tiling ? "App windows open the way Windows places them."
            : _tiler?.HeldByDesktop == true
                ? (_desktopTiling is { } desktop && ReferenceEquals(desktop.Link, _shellLink) ? desktop.State.Describe() + " " : "")
                  + "The hub's tiling waits while Helios Desktop tiles. Turn tiling off in Helios Desktop's Quick Access to tile from here."
            : TilingActive ? TilingPolicy.Describe(_preferences.Layout)
            : xbox ? "Tiling starts again when the PC wakes."
            : "Tiling starts when you enter Xbox mode. Turn on desktop tiling to use it here too.";
        TilingDesktopToggle.IsEnabled = _preferences.Tiling;
        RetileButton.IsEnabled = TilingActive;
    }
}
