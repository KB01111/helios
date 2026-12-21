using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Automation.Provider;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.Windows.System.Power;
using Windows.Graphics;
using VirtualKey = Windows.System.VirtualKey;
using WinRT.Interop;

namespace Helios_Launcher;

internal enum OverlayCommand { Resume, Home, Library, SwitchApps, QuitGame, Sleep, Restart, ShutDown }

/// <summary>What the overlay shows about the game in front.</summary>
internal sealed record OverlayGame(string Title, string Source, string? Artwork, DateTimeOffset? Started, bool CanQuit);

/// <summary>
/// The in-game overlay: a frosted panel that slides in from the left edge over a running game, opened with the
/// Xbox button or Ctrl+Shift+H. Steam games never get it; Steam's own overlay handles them. Mouse, keyboard and
/// controller all work: click or arrow to a choice, Enter or A to pick it, Escape or B to go back.
/// </summary>
public sealed partial class OverlayWindow : Window
{
    private sealed record Choice(string Glyph, string Label, Action Run, bool Accent = false, MenuCue Cue = MenuCue.Confirm);

    private const double PanelWidth = 440;
    private readonly nint _handle;
    private readonly DispatcherQueueTimer _tick;
    private readonly MenuSoundPlayer _menuSounds;
    private OverlayGame? _game;
    private Action _back;
    private bool _open, _closing, _activated, _allowClose, _controller, _onMain;

    internal OverlayWindow(MenuSoundPlayer menuSounds)
    {
        InitializeComponent();
        BlackLevel = HdrBlackLevel.ForSeeThroughWindow(Root, HdrHider, HdrHost, Motion.Compositor, AppWindow.Id);
        _menuSounds = menuSounds;
        Root.GettingFocus += (_, args) =>
        {
            if (IsOpen && !_controller && MenuSoundPlayer.IsKeyboardMove(args))
                _menuSounds.Play(MenuCue.Move);
        };
        MenuSoundPlayer.TrackScroll(ChoiceScroll, () =>
        {
            if (IsOpen)
                _menuSounds.Play(MenuCue.Scroll);
        });
        _handle = WindowNative.GetWindowHandle(this);
        _back = Resume;
        var presenter = OverlappedPresenter.Create();
        presenter.SetBorderAndTitleBar(false, false);
        presenter.IsAlwaysOnTop = true;
        presenter.IsResizable = false;
        presenter.IsMaximizable = false;
        presenter.IsMinimizable = false;
        AppWindow.SetPresenter(presenter);
        AppWindow.IsShownInSwitchers = false; // Alt+Tab and Task View should show the game, not the panel.
        AppWindow.SetIcon("Assets/AppIcon.ico");
        Foreground.SquareCorners(_handle);
        AppWindow.Closing += (_, args) =>
        {
            if (_allowClose)
                return;
            args.Cancel = true; // Alt+F4 on the panel resumes the game instead of closing anything.
            ResumeWithSound();
        };
        Activated += (_, args) =>
        {
            if (args.WindowActivationState != WindowActivationState.Deactivated)
            {
                _activated = true;
                return;
            }
            // Clicking the game (or Alt+Tab) dismisses the panel; the game already has the foreground.
            if (_open && _activated && !_closing)
                Dismiss(animate: false);
        };
        _tick = DispatcherQueue.CreateTimer();
        _tick.Interval = TimeSpan.FromSeconds(20);
        _tick.Tick += (_, _) => UpdateLiveText();
    }
    /// <summary>Keeps the overlay's dark tones deep while its display is in HDR.</summary>
    internal HdrBlackLevel BlackLevel { get; }


    internal bool IsOpen => _open && !_closing;

    /// <summary>The player chose something. Resume and the window-level choices close the panel first.</summary>
    internal event Action<OverlayCommand>? Command;

    /// <summary>The panel finished hiding, by choice or because the player clicked back into the game.</summary>
    internal event Action? Hidden;

    internal void Open(OverlayGame game, RectInt32 monitor, double scale, bool controller, global::Windows.UI.Color accent)
    {
        _game = game;
        _controller = controller;
        EdgeTop.Color = global::Windows.UI.Color.FromArgb(0, accent.R, accent.G, accent.B);
        EdgeMid.Color = global::Windows.UI.Color.FromArgb(0xCC, accent.R, accent.G, accent.B);
        EdgeBottom.Color = global::Windows.UI.Color.FromArgb(0, accent.R, accent.G, accent.B);

        NowSource.Text = game.Source.ToUpperInvariant();
        NowTitle.Text = game.Title;
        NowArt.Source = Tile.LoadArtwork(game.Artwork, 900);
        NowArt.Visibility = NowArt.Source is null ? Visibility.Collapsed : Visibility.Visible;
        UpdateLiveText();
        ShowMain();

        int width = (int)Math.Round(PanelWidth * Math.Max(1, scale));
        AppWindow.MoveAndResize(new RectInt32(monitor.X, monitor.Y, Math.Min(width, monitor.Width), monitor.Height));
        _open = true;
        _closing = false;
        _activated = false;
        AppWindow.Show(true);
        Activate();
        Foreground.Take(_handle);
        _tick.Start();
        AnimateIn();
        _menuSounds.Play(MenuCue.Open);
    }

    /// <summary>Hides the panel. The caller decides where the foreground goes next.</summary>
    internal void Dismiss(bool animate = true)
    {
        if (!_open || _closing)
            return;
        _closing = true;
        _tick.Stop();
        void Done()
        {
            if (!_closing)
                return;
            _closing = false;
            _open = false;
            AppWindow.Hide();
            NowArt.Source = null; // Hand the decoded art back while the game runs.
            Hidden?.Invoke();
        }
        if (animate)
            Motion.Exit(Panel, new Vector3(-40, 0, 0), 170, Done);
        else
            Done();
    }

    /// <summary>Closes the window for good when Helios exits.</summary>
    internal void Shutdown()
    {
        _allowClose = true;
        _tick.Stop();
        Close();
    }

    internal void HandleController(ControllerAction action)
    {
        if (!_controller)
        {
            _controller = true;
            RenderHints();
        }
        switch (action)
        {
            case ControllerAction.Up: Move(FocusNavigationDirection.Up); break;
            case ControllerAction.Down: Move(FocusNavigationDirection.Down); break;
            case ControllerAction.Left: Move(FocusNavigationDirection.Left); break;
            case ControllerAction.Right: Move(FocusNavigationDirection.Right); break;
            case ControllerAction.Confirm:
                if (FocusManager.GetFocusedElement(Root.XamlRoot) is Button { IsEnabled: true } button
                    && FrameworkElementAutomationPeer.CreatePeerForElement(button)?.GetPattern(PatternInterface.Invoke) is IInvokeProvider invoker)
                    invoker.Invoke();
                else
                    FocusFirst();
                break;
            case ControllerAction.Back: Back(); break;
            case ControllerAction.Guide: ResumeWithSound(); break;
            case ControllerAction.View:
                _menuSounds.Play(MenuCue.Open);
                ShowPower();
                break;
        }
    }

    // ---- Cards ----

    private void ShowMain()
    {
        _onMain = true;
        var choices = new List<Choice>
        {
            new("", "Resume game", Resume, Accent: true, Cue: MenuCue.Back),
            new("", "Helios Home", () => Run(OverlayCommand.Home)),
            new("", "Switch apps", () => Run(OverlayCommand.SwitchApps)),
            new("", "Library", () => Run(OverlayCommand.Library)),
        };
        if (_game?.CanQuit == true)
            choices.Add(new("", "Quit game", ConfirmQuit));
        choices.Add(new("", "Power", ShowPower, Cue: MenuCue.Open));
        ShowCard(null, null, choices, Resume);
    }

    private void ShowPower()
    {
        _onMain = false;
        ShowCard("Power", null,
        (Choice[])[
            new("", "Sleep", () => Run(OverlayCommand.Sleep)),
            new("", "Restart", () => Confirm("Restart now?", "Restart", OverlayCommand.Restart)),
            new("", "Shut down", () => Confirm("Shut down now?", "Shut down", OverlayCommand.ShutDown)),
            new("", "Back", ShowMain, Cue: MenuCue.Back),
        ], ShowMain);
    }

    private void Confirm(string title, string label, OverlayCommand command) =>
        ShowCard(title, "Save your game first. Unsaved progress may be lost.",
            (Choice[])[new("", label, () => Run(command), Accent: true), new("", "Back", ShowPower, Cue: MenuCue.Back)], ShowPower);

    private void ConfirmQuit()
    {
        _onMain = false;
        ShowCard($"Quit {_game?.Title}?",
            "Helios asks the game to close, as its own close button would. Some games ask you to confirm. Unsaved progress may be lost.",
            (Choice[])[new("", "Quit game", () => Run(OverlayCommand.QuitGame), Accent: true), new("", "Back", ShowMain, Cue: MenuCue.Back)], ShowMain);
    }

    private void ShowCard(string? title, string? message, IReadOnlyList<Choice> choices, Action back)
    {
        _back = back;
        CardTitle.Text = title ?? string.Empty;
        CardTitle.Visibility = title is null ? Visibility.Collapsed : Visibility.Visible;
        CardMessage.Text = message ?? string.Empty;
        CardMessage.Visibility = message is null ? Visibility.Collapsed : Visibility.Visible;
        Choices.Children.Clear();
        var pill = AppResources.Get<Style>("HeliosPill");
        var accent = AppResources.Get<Style>("HeliosAccentPill");
        foreach (var choice in choices)
        {
            var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 14 };
            content.Children.Add(new FontIcon { Glyph = choice.Glyph, FontSize = 17 });
            content.Children.Add(new TextBlock { Text = choice.Label });
            var button = new Button
            {
                Content = content,
                Style = choice.Accent ? accent : pill,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                MinHeight = 54,
                Padding = new Thickness(22, 12, 22, 12),
                CornerRadius = new CornerRadius(16),
                FontSize = 16,
            };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, choice.Label);
            button.Click += (_, _) =>
            {
                _menuSounds.Play(choice.Cue);
                choice.Run();
            };
            Choices.Children.Add(button);
        }
        RenderHints();
        if (_open)
            Motion.Stagger(Choices.Children, new Vector3(-22, 0, 0), stepMs: 28, durationMs: 360);
        DispatcherQueue.TryEnqueue(FocusFirst);
    }

    private void Resume() => Run(OverlayCommand.Resume);

    private void ResumeWithSound()
    {
        if (IsOpen)
            _menuSounds.Play(MenuCue.Back);
        Resume();
    }

    private void Back()
    {
        if (IsOpen)
            _menuSounds.Play(MenuCue.Back);
        _back();
    }

    private void Run(OverlayCommand command)
    {
        Dismiss();
        Command?.Invoke(command);
    }

    // ---- Input ----

    private void RootKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (args.Key is >= VirtualKey.GamepadA and <= VirtualKey.GamepadRightThumbstickLeft)
        {
            args.Handled = true; // XInput drives the controller; XAML's copy would double-activate.
            return;
        }
        if (_controller)
        {
            _controller = false;
            RenderHints();
        }
        bool ctrl = Microsoft.UI.Input.InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Control)
            .HasFlag(global::Windows.UI.Core.CoreVirtualKeyStates.Down);
        bool shift = Microsoft.UI.Input.InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Shift)
            .HasFlag(global::Windows.UI.Core.CoreVirtualKeyStates.Down);
        if (args.Key == VirtualKey.Escape || (ctrl && shift && args.Key == VirtualKey.H))
        {
            if (args.Key == VirtualKey.H)
                ResumeWithSound();
            else
                Back();
            args.Handled = true;
        }
    }

    private void RootPointerMoved(object sender, PointerRoutedEventArgs args)
    {
        if (!_controller || args.Pointer.PointerDeviceType == Microsoft.UI.Input.PointerDeviceType.Touch)
            return;
        _controller = false;
        RenderHints();
    }

    private void Move(FocusNavigationDirection direction)
    {
        if (FocusManager.TryMoveFocus(direction, new FindNextElementOptions { SearchRoot = Root }))
            _menuSounds.Play(MenuCue.Move);
        else if (FocusManager.GetFocusedElement(Root.XamlRoot) is null)
            FocusFirst();
    }

    private void FocusFirst()
    {
        if (Root.XamlRoot is null)
            return;
        Root.UpdateLayout();
        (Choices.Children.FirstOrDefault() as Control)?.Focus(FocusState.Programmatic);
    }

    private void RenderHints() => InputHints.Render(Hints,
    (InputHints.Hint[])[
        InputHints.Of("Select", "Enter", "A"),
        InputHints.Of(_onMain ? "Resume" : "Back", "Esc", "B"),
        InputHints.Of("Power", string.Empty, "View"),
    ], _controller);

    // ---- Live text ----

    private void UpdateLiveText()
    {
        Clock.Text = DateTime.Now.ToString("t");
        NowTime.Text = _game?.Started is { } started ? OverlayPolicy.PlayTime(DateTimeOffset.UtcNow - started) : "Running now";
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
            BatteryGlyph.Glyph = BatteryDisplay.Glyph(percent, charging, PowerManager.EnergySaverStatus == EnergySaverStatus.On);
            BatteryText.Text = $"{Math.Clamp(percent, 0, 100)}%";
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(Battery, BatteryDisplay.Label(percent, charging));
            Battery.Visibility = Visibility.Visible;
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidOperationException)
        {
            Battery.Visibility = Visibility.Collapsed;
        }
    }

    private void AnimateIn()
    {
        if (!Motion.Enabled)
            return;
        Motion.Enter(Panel, new Vector3(-64, 0, 0), 460);
        Motion.Enter(NowPlaying, new Vector3(0, 14, 0), 520, delayMs: 50);
        if (NowArt.Source is not null)
        {
            NowArt.CenterPoint = new Vector3((float)(PanelWidth - 58) / 2, 98, 0);
            Motion.Enter(NowArt, Vector3.Zero, 1100, delayMs: 50, fromScale: 1.12f);
        }
        Motion.Stagger(Choices.Children, new Vector3(-26, 0, 0), stepMs: 32, durationMs: 420, startMs: 110);
    }
}
