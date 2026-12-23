using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.Windows.System.Power;
using PowerManager = Microsoft.Windows.System.Power.PowerManager;

namespace Helios_Launcher;

/// <summary>
/// Console shell duties for the Xbox mode home: the power menu, the battery readout for handhelds, and recovering
/// cleanly from sleep, unexpected errors and close requests.
/// </summary>
public sealed partial class Dashboard
{
    private sealed record PowerChoice(string Glyph, string Label, Action Run, bool Accent = false, MenuCue Cue = MenuCue.Confirm);

    private Control? _powerReturnFocus;
    private bool _windowActive;
    private bool _suspended;

    private bool PowerMenuOpen => PowerOverlay.Visibility == Visibility.Visible && !_powerClosing;

    private void InitializeShell()
    {
        _window.CloseBlocked += () => OpenPowerMenu(fromClose: true);
        PowerManager.BatteryStatusChanged += PowerStateChanged;
        PowerManager.PowerSupplyStatusChanged += PowerStateChanged;
        PowerManager.RemainingChargePercentChanged += PowerStateChanged;
        PowerManager.EnergySaverStatusChanged += PowerStateChanged;
        PowerManager.SystemSuspendStatusChanged += SuspendStatusChanged;
        _window.Closed += (_, _) =>
        {
            PowerManager.BatteryStatusChanged -= PowerStateChanged;
            PowerManager.PowerSupplyStatusChanged -= PowerStateChanged;
            PowerManager.RemainingChargePercentChanged -= PowerStateChanged;
            PowerManager.EnergySaverStatusChanged -= PowerStateChanged;
            PowerManager.SystemSuspendStatusChanged -= SuspendStatusChanged;
        };
        UpdateBattery();
    }

    // ---- Battery ----

    private void PowerStateChanged(object? sender, object args) => DispatcherQueue.TryEnqueue(UpdateBattery);

    private void UpdateBattery()
    {
        try
        {
            var status = PowerManager.BatteryStatus;
            if (status == BatteryStatus.NotPresent)
            {
                Battery.Visibility = Visibility.Collapsed;
                return;
            }
            int percent = PowerManager.RemainingChargePercent;
            bool charging = status == BatteryStatus.Charging
                || (status != BatteryStatus.Discharging && PowerManager.PowerSupplyStatus == PowerSupplyStatus.Adequate);
            bool saver = PowerManager.EnergySaverStatus == EnergySaverStatus.On;
            BatteryGlyph.Glyph = BatteryDisplay.Glyph(percent, charging, saver);
            BatteryText.Text = $"{Math.Clamp(percent, 0, 100)}%";
            var brush = BatteryDisplay.IsLow(percent, charging)
                ? new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.ColorHelper.FromArgb(255, 255, 112, 96))
                : ThemeBrush("TextFillColorPrimaryBrush");
            BatteryGlyph.Foreground = brush;
            BatteryText.Foreground = brush;
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(Battery, BatteryDisplay.Label(percent, charging));
            Battery.Visibility = Visible(_size.Width >= (_shellHome ? 1110 : 700) && _preferences.ShowBattery);
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidOperationException)
        {
            Battery.Visibility = Visibility.Collapsed;
        }
    }

    // ---- Sleep and resume ----

    private void SuspendStatusChanged(object? sender, object args)
    {
        var status = PowerManager.SystemSuspendStatus;
        DispatcherQueue.TryEnqueue(() =>
        {
            if (status == SystemSuspendStatus.Entering)
            {
                // Forget held buttons: the press that put the PC to sleep must not act on wake.
                _suspended = true;
                _lifecycle.SetSystemSuspended(true);
                UpdateControllerPolling();
                _scanCancellation?.Cancel();
                _backdropDelay.Stop();
                return;
            }
            if (status is not (SystemSuspendStatus.AutoResume or SystemSuspendStatus.ManualResume))
                return;
            _suspended = false;
            _lifecycle.SetSystemSuspended(false);
            UpdateClock();
            UpdateBattery();
            UpdateXboxChrome();
            // Displays can change while asleep (dock, TV); Xbox mode must come back full screen.
            _window.SetFullScreen(_window.IsFullScreen);
            UpdateControllerPolling();
            // Drives and installs may have changed while the PC slept.
            if (status == SystemSuspendStatus.ManualResume)
                _ = RefreshLibraryAsync();
        });
    }

    // ---- Power menu ----

    private void PowerClicked(object sender, RoutedEventArgs args) => OpenPowerMenu(fromClose: false);

    private void OpenPowerMenu(bool fromClose)
    {
        if (!PowerMenuOpen)
        {
            _powerReturnFocus = FocusManager.GetFocusedElement(XamlRoot) as Control;
            PlayMenuSound(MenuCue.Open);
        }
        bool xbox = XboxMode.IsActive() == true;
        var choices = new List<PowerChoice>();
        if (InHeliosMode)
            choices.Add(new("", "Return to Windows", ReturnToDesktop, Accent: fromClose));
        choices.Add(Power.IsModernStandby()
            ? new("", "Turn off display", () => RunPower(PowerAction.TurnOffDisplay, "Requesting display off…"))
            : new("", "Sleep", () => RunPower(PowerAction.Sleep, "Requesting sleep…")));
        choices.Add(new("", "Restart", () => Confirm("Restart now?", PowerAction.Restart, "Restart", "Restarting…")));
        choices.Add(new("", "Shut down", () => Confirm("Shut down now?", PowerAction.ShutDown, "Shut down", "Shutting down…")));
        choices.Add(new("", "Sign out", () => Confirm("Sign out now?", PowerAction.SignOut, "Sign out", "Signing out…")));
        choices.Add(XboxMode.IsManagedHome()
            ? new("", "Close Helios", ConfirmClose)
            : new("", "Exit Helios", ExitFromPowerMenu));
        choices.Add(new("", "Cancel", () => ClosePowerMenu(), Cue: MenuCue.Back));
        ShowPowerCard(fromClose && xbox ? "Leave Helios?" : "Power",
            fromClose && xbox ? "Helios is your Xbox mode home. Return to Windows to keep it ready for Game Bar Home." : null,
            choices);
    }

    private void Confirm(string title, PowerAction action, string label, string progress) =>
        ShowPowerCard(title, "Save your progress in any open game first. Unsaved work in other apps may be lost.",
            (PowerChoice[])[new("", label, () => RunPower(action, progress), Accent: true), new("", "Back", () => OpenPowerMenu(false), Cue: MenuCue.Back)]);

    private void ConfirmClose() =>
        ShowPowerCard("Close Helios?",
            "Closing Helios can leave Xbox mode without a home screen. Use Win+F11 to return to the Windows desktop.",
            (PowerChoice[])[new("", "Close Helios", () => _window.CloseForReal(), Accent: true), new("", "Back", () => OpenPowerMenu(false), Cue: MenuCue.Back)]);

    private void ExitFromPowerMenu()
    {
        if (XboxMode.IsManagedHome())
            ConfirmClose();
        else
            _window.CloseForReal();
    }

    private int _powerFocus;

    private void ShowPowerCard(string title, string? message, IReadOnlyList<PowerChoice> choices, int focus = 0)
    {
        bool opening = !PowerMenuOpen;
        _powerFocus = focus;
        PowerExtra.Children.Clear();
        PowerExtra.Visibility = Visibility.Collapsed;
        _powerClosing = false;
        PowerOverlay.IsHitTestVisible = true;
        PowerTitle.Text = title;
        PowerMessage.Text = message ?? string.Empty;
        PowerMessage.Visibility = Visible(message is not null);
        PowerChoices.Children.Clear();
        var pill = AppResources.Get<Style>("HeliosPill");
        var accent = AppResources.Get<Style>("HeliosAccentPill");
        foreach (var choice in choices)
        {
            var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
            content.Children.Add(new FontIcon { Glyph = choice.Glyph, FontSize = 16 });
            content.Children.Add(new TextBlock { Text = choice.Label });
            var button = new Button
            {
                Content = content,
                Style = choice.Accent ? accent : pill,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                MinHeight = 50,
                CornerRadius = new CornerRadius(14),
            };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, choice.Label);
            button.Click += (_, _) =>
            {
                PlayMenuSound(choice.Cue);
                choice.Run();
            };
            PowerChoices.Children.Add(button);
        }
        PowerOverlay.Visibility = Visibility.Visible;
        AnimatePowerCard(opening);
        UpdateHints();
        DispatcherQueue.TryEnqueue(FocusPowerMenu);
    }

    private void FocusPowerMenu()
    {
        UpdateLayout();
        (PowerChoices.Children.ElementAtOrDefault(_powerFocus) as Control ?? PowerChoices.Children.FirstOrDefault() as Control)
            ?.Focus(FocusState.Programmatic);
    }

    private void ClosePowerMenu(bool playSound = false)
    {
        if (!PowerMenuOpen)
            return;
        if (playSound)
            PlayMenuSound(MenuCue.Back);
        // Fade out; input already treats the menu as closed.
        _powerClosing = true;
        PowerOverlay.IsHitTestVisible = false;
        Helios_Launcher.Graphics.Motion.Exit(PowerCard, new System.Numerics.Vector3(0, 14, 0), 150, () => { });
        Helios_Launcher.Graphics.Motion.Exit(PowerOverlay, System.Numerics.Vector3.Zero, 170, () =>
        {
            if (!_powerClosing)
                return; // Reopened while fading.
            _powerClosing = false;
            PowerOverlay.Visibility = Visibility.Collapsed;
            PowerOverlay.IsHitTestVisible = true;
            PowerChoices.Children.Clear();
            PowerExtra.Children.Clear();
            PowerExtra.Visibility = Visibility.Collapsed;
        });
        UpdateHints();
        var target = _powerReturnFocus;
        _powerReturnFocus = null;
        if (target is null || !target.Focus(FocusState.Programmatic))
            RestoreFocus();
    }

    private async void RunPower(PowerAction action, string progress)
    {
        ClosePowerMenu();
        Status.Text = progress;
        if (!await Task.Run(() => Power.Run(action)))
            Status.Text = "Windows did not allow that power action. Try it from Game Bar or the Start menu.";
        else if (action == PowerAction.TurnOffDisplay)
            Status.Text = "Display-off request sent to Windows.";
        else if (action == PowerAction.Sleep)
            Status.Text = "Sleep request accepted by Windows.";
    }

    private async void ReturnToDesktop()
    {
        ClosePowerMenu();
        await LeaveHeliosModeAsync();
    }

    private void PowerOverlayTapped(object sender, TappedRoutedEventArgs args) => ClosePowerMenu(playSound: true);
    private void PowerCardTapped(object sender, TappedRoutedEventArgs args) => args.Handled = true;
}
