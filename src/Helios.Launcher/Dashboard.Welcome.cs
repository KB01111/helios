using Helios.Library;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Helios_Launcher;

/// <summary>
/// The first-run welcome, after Ryoku's: teaches the few buttons that open almost everything, then lets you pick the
/// bar, the clock and the desktop widgets. It is a sheet in the power card, so it is modal and controller-first for
/// free. It shows once per PC (the library's settings remember it); the palette's "Welcome tour" opens it again.
/// </summary>
public sealed partial class Dashboard
{
    private const string WelcomeSetting = "welcomeSeen";

    private enum WelcomeStep { Keys, Desktop, Bar, Clock, Widgets }

    private bool _welcomePending = true;

    private static readonly (string Action, string Keys)[] WelcomeKeys =
    [
        ("Control Center", "View  ·  Ctrl+Shift+A"),
        ("Search and commands", "X  ·  Ctrl+Space"),
        ("Home", "Xbox button"),
        ("Switch apps", "Xbox button twice"),
        ("Settings", "Menu"),
        ("Home menu", "Ctrl+Shift+H"),
        ("Helios Gaming Mode / back to Windows", "Ctrl+Shift+M"),
    ];

    private void LoadWelcome(IReadOnlyDictionary<string, string> settings)
    {
        if (settings.ContainsKey(WelcomeSetting))
            _welcomePending = false;
        else if (!_welcomePending && _store is { } store)
            _ = SaveSettingAsync(store, WelcomeSetting, "true", "welcome tour"); // The palette opened it before the library loaded.
    }

    /// <summary>Shows the welcome once, when the dashboard is in front and nothing else is open.</summary>
    private void MaybeShowWelcome()
    {
        if (!_welcomePending || !_ready || _store is null || _closed || IntroShowing || LaunchShowing || !_windowActive
            || PowerMenuOpen || ControlCenterOpen || PaletteOpen || _homeMenu is not null)
            return;
        StartWelcome();
    }

    private void StartWelcome()
    {
        if (_welcomePending)
        {
            _welcomePending = false;
            // Remembered as soon as it shows: dismissing it is an answer too.
            if (_store is { } store)
                _ = SaveSettingAsync(store, WelcomeSetting, "true", "welcome tour");
        }
        ShowWelcome(WelcomeStep.Keys);
    }

    private void ShowWelcome(WelcomeStep step, int focus = 0)
    {
        if (ControlCenterOpen)
            CloseControlCenter(animate: false, playSound: false);
        switch (step)
        {
            case WelcomeStep.Keys:
                ShowPowerCard("Welcome to Helios",
                    "Seeing duplicate alerts? Turn off PixelPerch popups to keep Windows banners. For list-only alerts, go to Windows Settings > System > Notifications, choose the app and turn off Show notification banners. This silences both popups.",
                    (PowerChoice[])[
                        new("", "Next: desktop and gaming", () => ShowWelcome(WelcomeStep.Desktop), Accent: true),
                        new("", "Skip", () => ClosePowerMenu(), Cue: MenuCue.Back),
                    ]);
                FillWelcomeKeys();
                break;
            case WelcomeStep.Desktop:
                ShowPowerCard("Try Helios Desktop",
                    "Start in a window. Use Alt+Space to choose PixelPerch, Ink or Blue Space. In the Helios menu, choose whether to show the dynamic island or replace the taskbar in full screen. F11 switches views. Ctrl+Alt+Shift+W returns to Windows. For Xbox mode, choose your home app in Windows Settings > Gaming > Xbox mode.",
                    (PowerChoice[])[
                        new("", "Open desktop in a window", () =>
                        {
                            ClosePowerMenu();
                            OpenDesktopWindow();
                        }),
                        new("", "Choose Xbox mode home in Windows", () =>
                        {
                            ClosePowerMenu();
                            OpenSystemSurface("ms-settings:gaming-fullscreen", "Xbox mode settings");
                        }),
                        new("", "Next: pick a bar", () => ShowWelcome(WelcomeStep.Bar), Accent: true),
                        new("", "Back", () => ShowWelcome(WelcomeStep.Keys), Cue: MenuCue.Back),
                    ], focus);
                break;
            case WelcomeStep.Bar:
                ShowPowerCard("Pick a bar", "You can change it later in Settings > Desktop.",
                    (PowerChoice[])[
                        .. Enum.GetValues<BarStyle>().Select((style, index) => Choice(ShellWidgets.Label(style), BarDescription(style),
                            _preferences.Bar == style, () => Pick(_preferences with { Bar = style }, WelcomeStep.Bar, index))),
                        new("", "Next: pick a clock", () => ShowWelcome(WelcomeStep.Clock)),
                        new("", "Back", () => ShowWelcome(WelcomeStep.Desktop), Cue: MenuCue.Back),
                    ], focus);
                break;
            case WelcomeStep.Clock:
                ShowPowerCard("Pick a clock", "The clock is drawn on the desktop wallpaper.",
                    (PowerChoice[])[
                        .. Enum.GetValues<ClockFace>().Select((face, index) => Choice(ShellWidgets.Label(face), null,
                            _preferences.Clock == face, () => Pick(_preferences with { Clock = face }, WelcomeStep.Clock, index))),
                        new("", "Next: desktop widgets", () => ShowWelcome(WelcomeStep.Widgets)),
                        new("", "Back", () => ShowWelcome(WelcomeStep.Bar), Cue: MenuCue.Back),
                    ], focus);
                break;
            default:
                var p = _preferences;
                (string Label, bool On, Func<UiPreferences, UiPreferences> Toggle)[] widgets =
                [
                    ("Now playing", p.WidgetMedia, q => q with { WidgetMedia = !q.WidgetMedia }),
                    ("System monitor", p.WidgetSystem, q => q with { WidgetSystem = !q.WidgetSystem }),
                    ("Calendar", p.WidgetCalendar, q => q with { WidgetCalendar = !q.WidgetCalendar }),
                    ("Jump back in", p.WidgetGames, q => q with { WidgetGames = !q.WidgetGames }),
                    ("Good night", p.WidgetNight, q => q with { WidgetNight = !q.WidgetNight }),
                ];
                ShowPowerCard("Desktop widgets", "Select a widget to turn it on or off. They only update while the desktop is on screen.",
                    (PowerChoice[])[
                        .. widgets.Select((widget, index) => new PowerChoice(widget.On ? "" : "",
                            $"{widget.Label}  ·  {(widget.On ? "On" : "Off")}", () => Pick(widget.Toggle(_preferences), WelcomeStep.Widgets, index))),
                        new("", "Done", () => ClosePowerMenu(), Accent: true),
                        new("", "Back", () => ShowWelcome(WelcomeStep.Clock), Cue: MenuCue.Back),
                    ], focus);
                break;
        }

        static PowerChoice Choice(string label, string? detail, bool selected, Action run) =>
            new(selected ? "" : "", detail is null ? label : $"{label}  ·  {detail}", run, Accent: selected);

        static string BarDescription(BarStyle style) => style switch
        {
            BarStyle.Rail => "one flat strip",
            BarStyle.Kairos => "time in the middle",
            _ => "floating glass",
        };
    }

    /// <summary>Applies a choice at once, so the shell behind the sheet shows it, and redraws the step in place.</summary>
    private void Pick(UiPreferences next, WelcomeStep step, int focus)
    {
        if (next != _preferences)
            ApplyPreferences(next, persist: true);
        ShowWelcome(step, focus);
    }

    private void FillWelcomeKeys()
    {
        var grid = new Grid { ColumnSpacing = 16, RowSpacing = 8, Margin = new Thickness(0, 4, 0, 6) };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        for (int row = 0; row < WelcomeKeys.Length; row++)
        {
            var (action, keys) = WelcomeKeys[row];
            grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            var name = new TextBlock { Text = action, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold };
            var chord = new TextBlock { Text = keys, Foreground = ThemeBrush("HeliosMuted"), TextWrapping = TextWrapping.Wrap };
            Grid.SetRow(name, row);
            Grid.SetRow(chord, row);
            Grid.SetColumn(chord, 1);
            grid.Children.Add(name);
            grid.Children.Add(chord);
        }
        AutomationPropertiesHelper.SetName(grid, string.Join(". ", WelcomeKeys.Select(key => $"{key.Action}: {key.Keys}")));
        PowerExtra.Children.Add(grid);
        PowerExtra.Visibility = Visibility.Visible;
    }
}
