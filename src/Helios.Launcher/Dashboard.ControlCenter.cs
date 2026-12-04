using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Windows.Devices.Radios;
using Windows.Networking.Connectivity;

namespace Helios_Launcher;

/// <summary>
/// The Control Center: in Xbox mode there is no taskbar and no Windows quick settings, so the shell provides them.
/// Session (lock, sign out, restart, power), radios (Wi-Fi, Bluetooth, airplane mode), keep awake, tiling, HDR and
/// menu sounds, the master volume, the Windows power mode and what is playing. The status island in the bar shows the
/// network and volume and opens it; so do the View button and Ctrl+Shift+A. Nothing here polls: radios, volume and
/// the power mode are read when the panel opens, and the network glyph follows Windows' change event.
/// </summary>
public sealed partial class Dashboard
{
    private sealed record ControlTile(string Key, string Glyph, string Title, string State, bool On, Action Toggle);

    private bool _controlClosing;
    private bool _keepAwake;
    private bool _renderingControl;
    private RadioSnapshot? _radios;
    private int _radiosRequest;
    private int _radioWrites;
    private IReadOnlyList<Radio> _observedRadios = [];
    private DispatcherQueueTimer? _volumeApply;
    private double _pendingVolume = -1;
    private Control? _controlReturnFocus;

    private bool ControlCenterOpen => ControlLayer.Visibility == Visibility.Visible && !_controlClosing;

    private void InitializeControlCenter()
    {
        _volumeApply = DispatcherQueue.CreateTimer();
        _volumeApply.Interval = TimeSpan.FromMilliseconds(60);
        _volumeApply.IsRepeating = false;
        _volumeApply.Tick += (_, _) => ApplyPendingVolume();
        NetworkInformation.NetworkStatusChanged += NetworkStatusChanged;
        _window.Closed += (_, _) =>
        {
            NetworkInformation.NetworkStatusChanged -= NetworkStatusChanged;
            StopObservingRadios();
            _volumeApply.Stop();
            if (_keepAwake)
                SessionControls.SetKeepAwake(false);
        };
        UpdateNetworkStatus();
        UpdateVolumeStatus();
    }

    // ---- Status island ----

    private void NetworkStatusChanged(object? sender) => DispatcherQueue.TryEnqueue(UpdateNetworkStatus);

    private void UpdateNetworkStatus()
    {
        string label;
        try
        {
            var profile = NetworkInformation.GetInternetConnectionProfile();
            bool connected = profile?.GetNetworkConnectivityLevel() is NetworkConnectivityLevel.InternetAccess
                or NetworkConnectivityLevel.ConstrainedInternetAccess or NetworkConnectivityLevel.LocalAccess;
            bool wireless = profile?.IsWlanConnectionProfile == true;
            int? bars = wireless ? profile!.GetSignalBars() : null;
            NetworkGlyph.Glyph = ShellWidgets.NetworkGlyph(connected, wireless, bars);
            label = !connected ? "Not connected" : wireless ? $"Wi-Fi, {profile!.ProfileName}" : "Ethernet";
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidOperationException)
        {
            NetworkGlyph.Glyph = ShellWidgets.NetworkGlyph(false, false, null);
            label = "Network unknown";
        }
        ToolTipService.SetToolTip(NetworkGlyph, label);
        UpdateStatusName();
        if (ControlCenterOpen)
            _ = RefreshControlTilesAsync();
    }

    private void UpdateVolumeStatus()
    {
        var volume = AudioVolume.Read();
        VolumeGlyph.Visibility = Visible(volume is not null);
        if (volume is not { } current)
            return;
        VolumeGlyph.Glyph = ShellWidgets.VolumeGlyph(current.Level, current.Muted);
        ToolTipService.SetToolTip(VolumeGlyph, current.Muted ? "Muted" : $"Volume {current.Level * 100:0}%");
        UpdateStatusName();
    }

    private void UpdateStatusName()
    {
        string network = ToolTipService.GetToolTip(NetworkGlyph) as string ?? string.Empty;
        string volume = VolumeGlyph.Visibility == Visibility.Visible ? ToolTipService.GetToolTip(VolumeGlyph) as string ?? string.Empty : string.Empty;
        AutomationPropertiesHelper.SetName(StatusButton, $"Control Center. {network}. {volume}");
    }

    // ---- Open and close ----

    private void StatusClicked(object sender, RoutedEventArgs args) => ToggleControlCenter();

    private void ControlCenterShortcutInvoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        if (PowerMenuOpen || IntroShowing || PaletteOpen)
            return;
        args.Handled = true;
        ToggleControlCenter();
    }

    private void ToggleControlCenter()
    {
        if (ControlCenterOpen)
            CloseControlCenter(animate: true, playSound: true);
        else
            OpenControlCenter();
    }

    private void OpenControlCenter()
    {
        if (ControlCenterOpen || IntroShowing || LaunchShowing)
            return;
        ClosePalette(animate: false);
        CloseIsland(animate: false);
        if (CompactWidgetsFlyout.IsOpen)
            CompactWidgetsFlyout.Hide();
        _controlReturnFocus = FocusManager.GetFocusedElement(XamlRoot) as Control;
        _controlClosing = false;
        ControlLayer.IsHitTestVisible = true;
        ControlLayer.Visibility = Visibility.Visible;
        RecedeDesktop(true);
        PlayMenuSound(MenuCue.Open);
        RenderClockNow();
        RenderControlVolume();
        RenderPowerMode();
        RenderControlMedia(_media?.Current);
        RenderHdr(); // HDR may have changed outside Settings (a game, Windows); the tile reads the switch.
        RenderControlTiles();
        _ = RefreshControlTilesAsync();
        ControlScroll.ChangeView(null, 0, null, disableAnimation: true);
        if (AnimationsEnabled)
        {
            Motion.Enter(ControlCard, new Vector3(44, 0, 0), 380, fromOpacity: 0);
            if (ControlScroll.Content is Panel panel)
                Motion.Stagger(panel.Children, new Vector3(18, 0, 0), stepMs: 18, durationMs: 340, startMs: 40, limit: 12);
        }
        UpdateHints();
        DispatcherQueue.TryEnqueue(() =>
        {
            UpdateLayout();
            ControlLock.Focus(FocusState.Programmatic);
        });
    }

    private void CloseControlCenter(bool animate, bool playSound = false)
    {
        if (!ControlCenterOpen)
            return;
        if (playSound)
            PlayMenuSound(MenuCue.Back);
        _controlClosing = true;
        StopObservingRadios();
        ControlLayer.IsHitTestVisible = false;
        RecedeDesktop(PaletteOpen);
        void Hide()
        {
            if (!_controlClosing)
                return; // Reopened while it slid away.
            _controlClosing = false;
            ControlLayer.Visibility = Visibility.Collapsed;
            ControlLayer.IsHitTestVisible = true;
        }
        if (animate && AnimationsEnabled)
        {
            Motion.Exit(ControlCard, new Vector3(44, 0, 0), 180, () => { });
            Motion.Exit(ControlLayer, Vector3.Zero, 200, Hide);
        }
        else
        {
            Hide();
        }
        UpdateHints();
        var target = _controlReturnFocus;
        _controlReturnFocus = null;
        if (_windowActive && (target is null || !target.Focus(FocusState.Programmatic)))
            RestoreFocus();
    }

    private void ControlLayerTapped(object sender, TappedRoutedEventArgs args) => CloseControlCenter(animate: true, playSound: true);
    private void ControlCardTapped(object sender, TappedRoutedEventArgs args) => args.Handled = true;

    // ---- Tiles ----

    private async Task RefreshControlTilesAsync()
    {
        int request = ++_radiosRequest;
        var radios = await SessionControls.ReadRadiosAsync();
        if (request != _radiosRequest || _radioWrites > 0)
            return; // A newer read won, or a switch is still in flight and its requested state stays on the tile.
        _radios = radios;
        if (ControlCenterOpen)
            RenderControlTiles();
    }

    private void RenderControlTiles()
    {
        var tiles = new List<ControlTile>();
        var radios = _radios;
        string? wifiName = null;
        try
        {
            if (NetworkInformation.GetInternetConnectionProfile() is { IsWlanConnectionProfile: true } profile)
                wifiName = profile.ProfileName;
        }
        catch (System.Runtime.InteropServices.COMException)
        {
        }
        if (radios?.WiFi is { } wifi)
            tiles.Add(new("wifi", "", "Wi-Fi", wifi == RadioState.On ? wifiName ?? "On" : "Off", wifi == RadioState.On,
                () => SwitchRadio(RadioKind.WiFi, wifi != RadioState.On)));
        if (radios?.Bluetooth is { } bluetooth)
            tiles.Add(new("bluetooth", "", "Bluetooth", bluetooth == RadioState.On ? "On" : "Off", bluetooth == RadioState.On,
                () => SwitchRadio(RadioKind.Bluetooth, bluetooth != RadioState.On)));
        if (radios is { HasRadios: true })
            tiles.Add(new("airplane", "", "Airplane mode", radios.AirplaneMode ? "On" : "Off", radios.AirplaneMode,
                () => SwitchRadio(null, radios.AirplaneMode)));
        tiles.Add(new("awake", "", "Keep awake", _keepAwake ? "Until Helios closes" : "Off", _keepAwake, ToggleKeepAwake));
        tiles.Add(new("tiling", "", "Window tiling", _preferences.Tiling ? TilingPolicy.Label(_preferences.Layout) : "Off", _preferences.Tiling,
            () => ApplyPreferences(_preferences with { Tiling = !_preferences.Tiling }, persist: true)));
        if (HdrToggle.IsEnabled)
            tiles.Add(new("hdr", "", "HDR", HdrToggle.IsOn ? "On" : "Off", HdrToggle.IsOn, () => HdrToggle.IsOn = !HdrToggle.IsOn));
        tiles.Add(new("sounds", "", "Menu sounds", _preferences.Sounds ? "On" : "Off", _preferences.Sounds,
            () => ApplyPreferences(_preferences with { Sounds = !_preferences.Sounds }, persist: true)));

        string? focusedKey = FocusManager.GetFocusedElement(XamlRoot) is Button { Tag: string key } focusedTile
            && ControlTiles.Children.Contains(focusedTile) ? key : null;
        ControlTiles.Children.Clear();
        ControlTiles.RowDefinitions.Clear();
        for (int row = 0; row < (tiles.Count + 1) / 2; row++)
            ControlTiles.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        for (int index = 0; index < tiles.Count; index++)
        {
            var button = ControlTileButton(tiles[index]);
            Grid.SetRow(button, index / 2);
            Grid.SetColumn(button, index % 2);
            ControlTiles.Children.Add(button);
            if (tiles[index].Key == focusedKey)
                button.Focus(FocusState.Programmatic);
        }
    }

    private Button ControlTileButton(ControlTile tile)
    {
        var disc = new Border
        {
            Width = 36, Height = 36, CornerRadius = new CornerRadius(18),
            Background = tile.On ? ThemeBrush("HeliosOnAccent") : ThemeBrush("HeliosChip"),
            Child = new FontIcon { Glyph = tile.Glyph, FontSize = 16, Foreground = tile.On ? ThemeBrush("HeliosAccent") : ThemeBrush("TextFillColorPrimaryBrush") },
        };
        var text = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        text.Children.Add(new TextBlock { Text = tile.Title, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, TextTrimming = TextTrimming.CharacterEllipsis });
        text.Children.Add(new TextBlock { Text = tile.State, FontSize = 12, Opacity = .8, TextTrimming = TextTrimming.CharacterEllipsis });
        var content = new Grid { ColumnSpacing = 12 };
        content.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        content.ColumnDefinitions.Add(new ColumnDefinition());
        Grid.SetColumn(text, 1);
        content.Children.Add(disc);
        content.Children.Add(text);
        var button = new Button
        {
            Content = content,
            Style = AppResources.Get<Style>("HeliosControlTile"),
            Tag = tile.Key,
            Background = tile.On ? ThemeBrush("HeliosAccent") : ThemeBrush("HeliosChip"),
            Foreground = tile.On ? ThemeBrush("HeliosOnAccent") : ThemeBrush("TextFillColorPrimaryBrush"),
        };
        AutomationPropertiesHelper.SetName(button, $"{tile.Title}, {tile.State}");
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetItemStatus(button, tile.On ? "On" : "Off");
        button.Click += (_, _) =>
        {
            PlayMenuSound(MenuCue.Confirm);
            tile.Toggle();
            RenderControlTiles();
        };
        return button;
    }

    private async void SwitchRadio(RadioKind? kind, bool on)
    {
        ShowControlMessage(null);
        // Show the requested state at once, so a second press reverses this one instead of repeating it. Reads that
        // started before this request are dropped; the refresh below shows what Windows actually did.
        _radiosRequest++;
        var target = on ? RadioState.On : RadioState.Off;
        if (_radios is { } radios)
            _radios = kind switch
            {
                RadioKind.WiFi => radios with { WiFi = radios.WiFi is null ? null : target },
                RadioKind.Bluetooth => radios with { Bluetooth = radios.Bluetooth is null ? null : target },
                _ => new RadioSnapshot(radios.WiFi is null ? null : target, radios.Bluetooth is null ? null : target,
                    radios.MobileBroadband is null ? null : target),
            };
        _radioWrites++;
        bool switched;
        try
        {
            switched = await SessionControls.SetRadiosAsync(kind, on, ObserveRadios);
        }
        finally
        {
            _radioWrites--;
        }
        if (!switched)
            ShowControlMessage("Windows did not allow Helios to switch that radio. Use Windows settings for this one.");
        // Only the last write to finish commits Windows' state; an earlier one's read would undo a newer request.
        await RefreshControlTilesAsync();
    }

    private void ObserveRadios(IReadOnlyList<Radio> radios)
    {
        if (_closed || !ControlCenterOpen)
            return;
        StopObservingRadios();
        _observedRadios = radios;
        foreach (var radio in radios)
            radio.StateChanged += RadioStateChanged;
    }

    private void StopObservingRadios()
    {
        foreach (var radio in _observedRadios)
            radio.StateChanged -= RadioStateChanged;
        _observedRadios = [];
    }

    private void RadioStateChanged(Radio sender, object args) => DispatcherQueue.TryEnqueue(() =>
    {
        if (!_closed && ControlCenterOpen)
            _ = RefreshControlTilesAsync();
    });

    private void ToggleKeepAwake()
    {
        bool next = !_keepAwake;
        if (SessionControls.SetKeepAwake(next))
            _keepAwake = next;
        else
            ShowControlMessage("Windows did not accept the keep-awake request.");
    }

    private void ShowControlMessage(string? message)
    {
        ControlMessage.Text = message ?? string.Empty;
        ControlMessage.Visibility = Visible(message is not null);
    }

    // ---- Sound ----

    private void RenderControlVolume()
    {
        var volume = AudioVolume.Read();
        _renderingControl = true;
        SystemVolume.IsEnabled = ControlMute.IsEnabled = volume is not null;
        SystemVolume.Value = Math.Round((volume?.Level ?? 0) * 100);
        _renderingControl = false;
        SystemVolumeText.Text = volume is null ? "None" : $"{SystemVolume.Value:0}%";
        ControlMuteGlyph.Glyph = ShellWidgets.VolumeGlyph(volume?.Level ?? 0, volume?.Muted ?? false);
        AutomationPropertiesHelper.SetName(ControlMute, volume?.Muted == true ? "Unmute" : "Mute");
        UpdateVolumeStatus();
    }

    private void SystemVolumeChanged(object sender, RangeBaseValueChangedEventArgs args)
    {
        if (_renderingControl || SystemVolumeText is null)
            return;
        SystemVolumeText.Text = $"{args.NewValue:0}%";
        _pendingVolume = args.NewValue / 100;
        // Dragging fires many changes; Core Audio gets the latest one every 60 ms.
        if (_volumeApply is { IsRunning: false } timer)
            timer.Start();
    }

    private void ApplyPendingVolume()
    {
        if (_pendingVolume < 0)
            return;
        bool applied = AudioVolume.SetLevel((float)_pendingVolume);
        _pendingVolume = -1;
        if (!applied)
        {
            RenderControlVolume(); // Show the endpoint's real level (or none) rather than the rejected one.
            return;
        }
        var volume = AudioVolume.Read();
        ControlMuteGlyph.Glyph = ShellWidgets.VolumeGlyph(volume?.Level ?? 0, volume?.Muted ?? false);
        AutomationPropertiesHelper.SetName(ControlMute, volume?.Muted == true ? "Unmute" : "Mute");
        UpdateVolumeStatus();
    }

    private void ControlMuteClicked(object sender, RoutedEventArgs args)
    {
        // A slider move still waiting for its 60 ms tick would unmute after this; apply it first.
        _volumeApply?.Stop();
        ApplyPendingVolume();
        if (AudioVolume.Read() is { } volume)
            AudioVolume.SetMuted(!volume.Muted);
        PlayMenuSound(MenuCue.Confirm);
        RenderControlVolume();
    }

    // ---- Power mode ----

    private void RenderPowerMode()
    {
        var current = SessionControls.ReadPowerMode();
        PowerModeHeading.Visibility = PowerModeRow.Visibility = Visible(current is not null);
        if (current is not { } mode)
            return;
        PowerModeRow.Children.Clear();
        int column = 0;
        foreach (var option in Enum.GetValues<PowerMode>())
        {
            var button = new Button
            {
                Content = ShellWidgets.Label(option),
                Style = AppResources.Get<Style>("HeliosPill"),
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Padding = new Thickness(8, 10, 8, 10),
                FontSize = 14,
            };
            StyleChip(button, option == mode);
            AutomationPropertiesHelper.SetName(button, option == mode ? $"Power mode {ShellWidgets.Label(option)}, selected" : $"Power mode {ShellWidgets.Label(option)}");
            button.Click += (_, _) =>
            {
                PlayMenuSound(MenuCue.Confirm);
                if (!SessionControls.SetPowerMode(option))
                    ShowControlMessage("Windows did not change the power mode. On some PCs it is managed by the manufacturer's app.");
                RenderPowerMode();
                (PowerModeRow.Children[(int)option] as Control)?.Focus(FocusState.Programmatic);
            };
            Grid.SetColumn(button, column++);
            PowerModeRow.Children.Add(button);
        }
    }

    // ---- Media ----

    private void RenderControlMedia(MediaSnapshot? media)
    {
        ControlMedia.Visibility = Visible(media is not null);
        if (media is null)
            return;
        ControlMediaTitle.Text = media.Title;
        ControlMediaArtist.Text = media.Artist;
        ControlMediaGlyph.Glyph = media.IsPlaying ? "\uE769" : "\uE768";
        ControlMediaArtist.Visibility = Visible(media.Artist.Length > 0);
        ControlMediaPlayPause.IsEnabled = media.CanPlayPause;
        string name = media.IsPlaying ? "Pause" : "Play";
        AutomationPropertiesHelper.SetName(ControlMediaPlayPause, name);
        ToolTipService.SetToolTip(ControlMediaPlayPause, name);
    }

    // ---- Session ----

    private void ControlLockClicked(object sender, RoutedEventArgs args)
    {
        CloseControlCenter(animate: false);
        if (!SessionControls.Lock())
            Status.Text = "Windows did not lock the PC.";
    }

    private void ControlSignOutClicked(object sender, RoutedEventArgs args)
    {
        CloseControlCenter(animate: false);
        Confirm("Sign out now?", PowerAction.SignOut, "Sign out", "Signing out…");
    }

    private void ControlRestartClicked(object sender, RoutedEventArgs args)
    {
        CloseControlCenter(animate: false);
        Confirm("Restart now?", PowerAction.Restart, "Restart", "Restarting…");
    }

    private void ControlPowerClicked(object sender, RoutedEventArgs args)
    {
        CloseControlCenter(animate: false);
        OpenPowerMenu(fromClose: false);
    }

    private void ControlDisplayClicked(object sender, RoutedEventArgs args)
    {
        CloseControlCenter(animate: false);
        OpenSettingsPage(SettingsPage.Display);
    }

    private void ControlSettingsClicked(object sender, RoutedEventArgs args)
    {
        CloseControlCenter(animate: false);
        Navigate(Screen.Settings, MenuCue.Switch);
    }
}
