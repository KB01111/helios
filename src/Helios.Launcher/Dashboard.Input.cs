using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Automation.Provider;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.System;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private const string ControllerSetting = "controllerEnabled";
    private const string AdaptiveHintsSetting = "adaptiveHints";
    private bool _controllerEnabled = true;
    private bool _adaptiveHints = true;
    private bool _controllerInput;
    private bool _renderingInput;

    private void LoadInputSettings(IReadOnlyDictionary<string, string> settings)
    {
        _controllerEnabled = settings.GetValueOrDefault(ControllerSetting) != "false";
        _adaptiveHints = settings.GetValueOrDefault(AdaptiveHintsSetting) != "false";
        _renderingInput = true;
        ControllerToggle.IsOn = _controllerEnabled;
        ControllerToggle.IsEnabled = true;
        AdaptiveHintsToggle.IsOn = _adaptiveHints;
        AdaptiveHintsToggle.IsEnabled = _controllerEnabled;
        _renderingInput = false;
        UpdateControllerPolling();
        UpdateHints();
    }

    private async void InputSettingsChanged(object sender, RoutedEventArgs args)
    {
        if (_renderingInput || _store is not { } store)
            return;
        PlayMenuSound(MenuCue.Confirm);
        _controllerEnabled = ControllerToggle.IsOn;
        _adaptiveHints = AdaptiveHintsToggle.IsOn;
        AdaptiveHintsToggle.IsEnabled = _controllerEnabled;
        UpdateControllerPolling();
        UpdateHints();
        var (key, enabled) = ReferenceEquals(sender, ControllerToggle)
            ? (ControllerSetting, _controllerEnabled) : (AdaptiveHintsSetting, _adaptiveHints);
        await SaveSettingAsync(store, key, enabled ? "true" : "false", "input preference");
    }

    // UpdateControllerPolling lives in Dashboard.Overlay.cs: it also keeps the Xbox button alive while a game is in front.

    private void SetInputSource(bool controller)
    {
        if (_controllerInput == controller)
            return;
        _controllerInput = controller;
        UpdateHints();
        if (LaunchShowing)
            LaunchHint.Text = controller ? "Press B to return to Helios" : "Press Esc to return to Helios";
    }

    private void RootPointerPressed(object sender, PointerRoutedEventArgs args) => SetInputSource(false);

    private void SearchShortcutInvoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        if (PowerMenuOpen || _homeMenu is not null)
            return;
        args.Handled = true;
        SetInputSource(false);
        if (IntroShowing)
        {
            _focusSearchAfterIntro = true;
            FinishIntro();
            return;
        }
        FocusSearchBox();
    }

    private bool _focusSearchAfterIntro;

    private void FocusSearchBox()
    {
        if (_screen != Screen.Library)
            Navigate(Screen.Library, MenuCue.Switch);
        KeyboardPane.Visibility = Visibility.Collapsed;
        DispatcherQueue.TryEnqueue(() => Search.Focus(FocusState.Keyboard));
    }

    private void RootKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (args.Key is >= VirtualKey.GamepadA and <= VirtualKey.GamepadRightThumbstickLeft)
        {
            // These inputs are handled by XInput while the dashboard owns focus.
            args.Handled = true;
            return;
        }
        SetInputSource(false);
        if (PaletteOpen)
        {
            args.Handled = HandlePaletteKey(args.Key);
            return;
        }
        if (IslandOpen && args.Key == VirtualKey.Escape)
        {
            CloseIsland(animate: true);
            args.Handled = true;
            return;
        }
        if (ControlCenterOpen && args.Key == VirtualKey.Escape)
        {
            CloseControlCenter(animate: true, playSound: true);
            args.Handled = true;
            return;
        }
        if (IntroShowing)
        {
            // Nothing behind the intro should move; Enter, Space or Escape skips straight to the dashboard.
            if (args.Key is VirtualKey.Enter or VirtualKey.Space or VirtualKey.Escape)
                FinishIntro();
            args.Handled = args.Key is not (VirtualKey.F11 or VirtualKey.Control or VirtualKey.LeftControl or VirtualKey.RightControl)
                && !(args.Key == VirtualKey.K && IsKeyDown(VirtualKey.Control));
            if (args.Handled)
                return;
        }
        if (LaunchShowing)
        {
            if (args.Key == VirtualKey.Escape)
                HideLaunch(animate: true, playSound: true);
            args.Handled = args.Key is not VirtualKey.F11;
            if (args.Handled)
                return;
        }
        if (!PowerMenuOpen && !ControlCenterOpen && _homeMenu is null && Shortcut(args.Key))
        {
            args.Handled = true;
            return;
        }
        if ((PowerMenuOpen || ControlCenterOpen || IslandOpen) && args.Key is VirtualKey.Up or VirtualKey.Down or VirtualKey.Left or VirtualKey.Right
            && !((ControlCenterOpen || IslandOpen) && FocusManager.GetFocusedElement(XamlRoot) is Slider && args.Key is VirtualKey.Left or VirtualKey.Right))
        {
            // Keep arrow keys inside the modal power menu and the Control Center (a slider keeps Left and Right).
            MoveFocus(args.Key switch
            {
                VirtualKey.Up => FocusNavigationDirection.Up,
                VirtualKey.Down => FocusNavigationDirection.Down,
                VirtualKey.Left => FocusNavigationDirection.Left,
                _ => FocusNavigationDirection.Right,
            });
            args.Handled = true;
            return;
        }
        if (args.Key == VirtualKey.Escape)
        {
            if (PowerMenuOpen || _screen != Screen.Home)
            {
                Back();
                args.Handled = true;
            }
        }
        else if (args.Key == VirtualKey.F11 && !InHeliosMode && !PowerMenuOpen && !WindowsKeyDown())
        {
            ApplyFullScreen(!_window.IsFullScreen);
            args.Handled = true;
        }
    }

    private static bool WindowsKeyDown() => IsKeyDown(VirtualKey.LeftWindows) || IsKeyDown(VirtualKey.RightWindows);

    private static bool IsKeyDown(VirtualKey key) =>
        (Microsoft.UI.Input.InputKeyboardSource.GetKeyStateForCurrentThread(key) & global::Windows.UI.Core.CoreVirtualKeyStates.Down) != 0;

    /// <summary>Keyboard shortcuts for what the controller's Y button and bumpers do. Ctrl+K (search) is an accelerator.</summary>
    private bool Shortcut(VirtualKey key)
    {
        if (!IsKeyDown(VirtualKey.Control))
            return false;
        switch (key)
        {
            case VirtualKey.D:
                ToggleFavoriteFromFocus();
                return true;
            case VirtualKey.Tab:
                CycleTab(IsKeyDown(VirtualKey.Shift) ? -1 : 1);
                return true;
            default:
                return false;
        }
    }

    // One small handler per controller action keeps each path flat and easy to test by hand.
    private void HandleController(ControllerAction action)
    {
        SetInputSource(true);
        if (_switcher?.IsOpen == true)
        {
            _switcher.HandleController(action);
            return;
        }
        if (action == ControllerAction.Switcher)
        {
            SwitcherRequested(controller: true);
            return;
        }
        if (_overlay?.IsOpen == true)
        {
            _overlay.HandleController(action);
            return;
        }
        if (action == ControllerAction.Guide)
        {
            GuidePressed();
            return;
        }
        if (!_windowActive)
            return; // Background mode only listens for the Xbox button.
        if (PaletteOpen)
        {
            switch (action)
            {
                case ControllerAction.Back: HandlePaletteKey(VirtualKey.Escape); break;
                case ControllerAction.Confirm: HandlePaletteKey(VirtualKey.Enter); break;
                case ControllerAction.Up: HandlePaletteKey(VirtualKey.Up); break;
                case ControllerAction.Down: HandlePaletteKey(VirtualKey.Down); break;
            }
            return;
        }
        if (IslandOpen || CompactWidgetsFlyout.IsOpen)
        {
            switch (action)
            {
                case ControllerAction.Back:
                    if (IslandOpen)
                        CloseIsland(animate: true);
                    else
                        CompactWidgetsFlyout.Hide();
                    break;
                case ControllerAction.Confirm: ConfirmFocused(); break;
                case ControllerAction.Up: MoveFocus(FocusNavigationDirection.Up); break;
                case ControllerAction.Down: MoveFocus(FocusNavigationDirection.Down); break;
                case ControllerAction.Left: MoveOrAdjust(FocusNavigationDirection.Left); break;
                case ControllerAction.Right: MoveOrAdjust(FocusNavigationDirection.Right); break;
            }
            return;
        }
        if (ControlCenterOpen)
        {
            switch (action)
            {
                case ControllerAction.Back or ControllerAction.View:
                    CloseControlCenter(animate: true, playSound: true);
                    break;
                case ControllerAction.Confirm:
                    ConfirmFocused();
                    break;
                case ControllerAction.Up:
                    MoveFocus(FocusNavigationDirection.Up);
                    break;
                case ControllerAction.Down:
                    MoveFocus(FocusNavigationDirection.Down);
                    break;
                case ControllerAction.Left:
                    MoveOrAdjust(FocusNavigationDirection.Left);
                    break;
                case ControllerAction.Right:
                    MoveOrAdjust(FocusNavigationDirection.Right);
                    break;
            }
            return;
        }
        if (IntroShowing)
        {
            if (action is ControllerAction.Confirm or ControllerAction.Back or ControllerAction.Menu)
                FinishIntro();
            return;
        }
        if (LaunchShowing)
        {
            if (action == ControllerAction.Back)
                HideLaunch(animate: true, playSound: true);
            return;
        }
        // The power menu is modal: only movement, select and back reach it.
        if (PowerMenuOpen && action is not (ControllerAction.Up or ControllerAction.Down or ControllerAction.Left
            or ControllerAction.Right or ControllerAction.Confirm or ControllerAction.Back or ControllerAction.View))
            return;
        Action handler = action switch
        {
            ControllerAction.Back => Back,
            ControllerAction.PreviousTab => () => CycleTab(-1),
            ControllerAction.NextTab => () => CycleTab(1),
            ControllerAction.Menu => () => Navigate(Screen.Settings, MenuCue.Switch),
            // View is the system button: the Control Center, which holds power and session too.
            ControllerAction.View => () =>
            {
                if (PowerMenuOpen)
                    ClosePowerMenu(playSound: true);
                else
                    OpenControlCenter();
            },
            ControllerAction.Search => OpenSearch,
            ControllerAction.Favorite => ToggleFavoriteFromFocus,
            ControllerAction.PreviousFilter => () => CycleFilter(-1),
            ControllerAction.NextFilter => () => CycleFilter(1),
            ControllerAction.Confirm => ConfirmFocused,
            ControllerAction.Up => () => MoveFocus(FocusNavigationDirection.Up),
            ControllerAction.Down => () => MoveFocus(FocusNavigationDirection.Down),
            ControllerAction.Left => () => MoveOrAdjust(FocusNavigationDirection.Left),
            _ => () => MoveOrAdjust(FocusNavigationDirection.Right),
        };
        handler();
    }

    private void CycleTab(int step)
    {
        if (_shellHome)
        {
            // Details belongs to the tab it was opened from.
            var tab = _screen == Screen.Details ? _returnScreen : _screen;
            int currentXbox = tab switch
            {
                Screen.Home => ShellPlayHome ? 1 : 0,
                Screen.Settings => 3,
                _ => 2,
            };
            switch ((currentXbox + step + 4) % 4)
            {
                case 0: ShowShellHome(HomeFocus.Work); break;
                case 1: ShowShellHome(HomeFocus.Play); break;
                case 2: ShowGameLibrary(); break;
                case 3: Navigate(Screen.Settings, MenuCue.Switch); break;
            }
            return;
        }
        Screen[] tabs = [Screen.Home, Screen.Library, Screen.Settings];
        int current = _screen switch { Screen.Home => 0, Screen.Settings => 2, _ => 1 };
        Navigate(tabs[(current + step + tabs.Length) % tabs.Length], MenuCue.Switch);
    }

    private void OpenSearch()
    {
        if (_screen != Screen.Library)
            Navigate(Screen.Library);
        DispatcherQueue.TryEnqueue(ShowKeyboard);
    }

    private void CycleFilter(int step)
    {
        if (_screen != Screen.Library)
            return;
        SetFilter(LibraryViews.Cycle(_filter, step), fromInput: true);
        DispatcherQueue.TryEnqueue(RestoreFocus);
    }

    private void ConfirmFocused()
    {
        switch (FocusManager.GetFocusedElement(XamlRoot))
        {
            case TextBox text when text == Search:
                ShowKeyboard();
                break;
            case ToggleSwitch { IsEnabled: true } toggle:
                toggle.IsOn = !toggle.IsOn;
                break;
            case Button { IsEnabled: true } button:
                Invoke(button);
                break;
            case Slider:
                break; // Left and right adjust it; A has nothing to confirm.
            default:
                RestoreFocus();
                break;
        }
    }

    private static void Invoke(Button button)
    {
        var peer = FrameworkElementAutomationPeer.CreatePeerForElement(button);
        if (peer?.GetPattern(PatternInterface.Invoke) is IInvokeProvider invoker)
            invoker.Invoke();
    }

    /// <summary>Left and right change a focused slider's value, as they would with the keyboard; otherwise they move focus.</summary>
    private void MoveOrAdjust(FocusNavigationDirection direction)
    {
        if (!PowerMenuOpen && FocusManager.GetFocusedElement(XamlRoot) is Slider { IsEnabled: true } slider)
        {
            double step = slider.SmallChange > 0 ? slider.SmallChange : 1;
            slider.Value = Math.Clamp(slider.Value + (direction == FocusNavigationDirection.Left ? -step : step), slider.Minimum, slider.Maximum);
            return;
        }
        MoveFocus(direction);
    }

    private void MoveFocus(FocusNavigationDirection direction)
    {
        DependencyObject root = PowerMenuOpen ? PowerOverlay : ControlCenterOpen ? ControlCard : IslandOpen ? IslandCard
            : CompactWidgetsFlyout.IsOpen ? CompactWidgetsScroll : Root;
        if (!FocusManager.TryMoveFocus(direction, new FindNextElementOptions { SearchRoot = root }))
        {
            if (FocusManager.GetFocusedElement(XamlRoot) is null)
                RestoreFocus();
            return;
        }
        PlayMenuSound(MenuCue.Move);
        // Anchored Home shelves scroll themselves when a tile takes focus (AnchorShelf).
        if (FocusManager.GetFocusedElement(XamlRoot) is FrameworkElement focused && !ShelfIsAnchored(focused))
            focused.StartBringIntoView(new BringIntoViewOptions { AnimationDesired = AnimationsEnabled });
    }

    private void ShowKeyboard()
    {
        if (SearchKeyboard.ItemsSource is null)
        {
            string[] keys = [.."ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".Select(letter => letter.ToString()), "Space", "⌫", "Clear"];
            var style = AppResources.Get<Style>("HeliosPill");
            SearchKeyboard.ItemsSource = keys.Select(key =>
            {
                var button = new Button
                {
                    Content = key, Style = style, MinHeight = 46, Padding = new Thickness(0), CornerRadius = new CornerRadius(12),
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                    VerticalAlignment = VerticalAlignment.Stretch,
                };
                if (key == "⌫")
                    Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, "Delete");
                else if (key == "Clear")
                    Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, "Clear search");
                button.Click += (_, _) =>
                {
                    PlayMenuSound(MenuCue.Confirm);
                    Search.Text = key switch
                    {
                        "⌫" => Search.Text.Length != 0 ? Search.Text[..^1] : string.Empty,
                        "Space" => Search.Text + " ",
                        "Clear" => string.Empty,
                        _ => Search.Text + key,
                    };
                };
                return button;
            }).ToArray();
        }
        bool wasHidden = KeyboardPane.Visibility != Visibility.Visible;
        KeyboardPane.Visibility = Visibility.Visible;
        if (wasHidden)
        {
            PlayMenuSound(MenuCue.Open);
            Motion.Enter(KeyboardPane, new System.Numerics.Vector3(0, -14, 0), 380);
        }
        DispatcherQueue.TryEnqueue(() =>
        {
            UpdateLayout();
            (SearchKeyboard.GetOrCreateElement(0) as Button)?.Focus(FocusState.Programmatic);
        });
    }

    private async void ToggleFavoriteFromFocus()
    {
        GameEntry? game = FocusManager.GetFocusedElement(XamlRoot) is Button { Tag: GameEntry focused } ? focused
            : _screen == Screen.Details ? _selected : null;
        if (game is not null)
            await ToggleFavoriteAsync(game);
    }

    private void SearchKeysClicked(object sender, RoutedEventArgs args) => ShowKeyboard();
    private void DoneTyping(object sender, RoutedEventArgs args) => Back();
}
