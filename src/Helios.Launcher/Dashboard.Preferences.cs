using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;

namespace Helios_Launcher;

/// <summary>
/// Per-PC preferences (motion, focus, sound, display extras) and the Settings sidebar. Preferences are applied live,
/// saved as one JSON value, and fed to the graphics engine, which folds them into the active graphics profile.
/// </summary>
public sealed partial class Dashboard
{
    private enum SettingsPage { XboxMode, Apps, Tiling, Bluetooth, Windows, Appearance, Desktop, Motion, Graphics, Sound, Overlay, Input, Plugins, Display, About }

    private UiPreferences _preferences = UiPreferences.Default;
    private readonly List<Action> _preferenceRenderers = [];
    private readonly Dictionary<SettingsPage, Button> _settingsButtons = [];
    private TabIndicator _settingsIndicator = null!;
    private SettingsPage _settingsPage = SettingsPage.XboxMode;
    private bool _renderingPreferences;
    private bool _settingsNarrow;
    private bool _preferencesPending;
    private DispatcherQueueTimer? _volumeSample;

    private static readonly (SettingsPage Page, string Glyph, string Label)[] SettingsCategories =
    [
        (SettingsPage.XboxMode, "", "Gaming Mode"),
        (SettingsPage.Apps, "", "Apps and switching"),
        (SettingsPage.Tiling, "", "Window tiling"),
        (SettingsPage.Bluetooth, "\uE702", "Bluetooth"),
        (SettingsPage.Windows, "\uE713", "Windows"),
        (SettingsPage.Appearance, "", "Appearance"),
        (SettingsPage.Desktop, "\uE7F4", "Desktop"),
        (SettingsPage.Motion, "", "Motion"),
        (SettingsPage.Graphics, "", "Graphics"),
        (SettingsPage.Sound, "", "Sound"),
        (SettingsPage.Overlay, "", "In-game overlay"),
        (SettingsPage.Input, "", "Input"),
        (SettingsPage.Plugins, "\uEA86", "Plugins"),
        (SettingsPage.Display, "", "Display and startup"),
        (SettingsPage.About, "", "About"),
    ];

    private void InitializePreferences()
    {
        BuildSettingsNav();
        BuildMotionRows();
        RenderPreferences();
        ApplySound();
    }

    private void LoadPreferences(IReadOnlyDictionary<string, string> settings)
    {
        bool pending = _preferencesPending;
        _preferencesPending = false;
        if (pending && _store is { } store)
        {
            // Changed before the library opened: keep the newer choice and save it now.
            _ = SaveSettingAsync(store, UiPreferences.SettingKey, _preferences.ToJson(), "display preferences");
            return;
        }
        ApplyPreferences(UiPreferences.FromJson(settings.GetValueOrDefault(UiPreferences.SettingKey)), persist: false);
    }

    private void ApplyPreferences(UiPreferences preferences, bool persist, bool selectHome = false)
    {
        preferences = preferences.Normalize();
        var previous = _preferences;
        bool restoreHome = selectHome && _requestedPlayHome;
        if (selectHome)
            _requestedPlayHome = false;
        _preferences = preferences;
        _graphics.SetPreferences(preferences); // Raises ProfileChanged when effects change: backdrop and particles follow.
        _hdrBlackLevel.Enabled = preferences.HdrBlackLevel;
        if (_overlay is { } overlay)
            overlay.BlackLevel.Enabled = preferences.HdrBlackLevel;
        if (_switcher is { } switcher)
            switcher.BlackLevel.Enabled = preferences.HdrBlackLevel;
        if (previous.Focus != preferences.Focus || previous.Zoom != preferences.Zoom || previous.Labels != preferences.Labels)
            TileEffects.ApplyAll();
        if (previous.Zoom != preferences.Zoom || previous.Focus != preferences.Focus)
            ApplyLayoutMetrics();
        if (previous.Home != preferences.Home || restoreHome)
        {
            ApplyHomeFocus();
            ApplyWorkspaceGraphics();
            RenderHomeTabs();
            if (_screen == Screen.Home)
                RefreshHomeHero();
        }
        if (previous.Clock != preferences.Clock || previous.WidgetMedia != preferences.WidgetMedia
            || previous.WidgetSystem != preferences.WidgetSystem || previous.WidgetCalendar != preferences.WidgetCalendar
            || previous.WidgetGames != preferences.WidgetGames || previous.WidgetNight != preferences.WidgetNight)
            ApplyDesktopWidgets();
        if (previous.Bar != preferences.Bar)
            RenderShellLayout(); // Restyles the bar and moves the clock.
        if (_shellInWindow != preferences.ShellInWindow)
        {
            // A window on the Windows desktop switches between the Helios desktop and the classic Home right away.
            _shellInWindow = preferences.ShellInWindow;
            RefreshShellPresentation(force: false);
        }
        if (previous.MatchWallpaper != preferences.MatchWallpaper)
            ApplyWallpaperAccent();
        if (previous.Curve != preferences.Curve && persist)
            DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, PlayCurvePreview);
        ApplySound();
        UpdateClock();
        UpdateBattery();
        ApplyBackdropBrightness();
        ApplyTiling();
        RenderPreferences();
        if (!persist)
            return;
        if (_store is { } store)
            _ = SaveSettingAsync(store, UiPreferences.SettingKey, preferences.ToJson(), "display preferences");
        else
            _preferencesPending = true;
    }

    private void ApplySound()
    {
        ElementSoundPlayer.State = ElementSoundPlayerState.Off;
        // Silent until the library has opened, so a saved "sounds off" is honored before the first cue.
        _menuSounds.SetVolume(_ready && _preferences.Sounds ? _preferences.SoundVolume : 0);
    }

    private void ApplyBackdropBrightness() =>
        _backdrop.SetOpacity((float)Math.Clamp((WorkWallpaperVisible ? .94 : _backdropOpacity) * _preferences.BrightnessFactor, 0, 1));

    // ---- Settings sidebar ----

    private void BuildSettingsNav()
    {
        var style = AppResources.Get<Style>("HeliosTab");
        foreach (var (page, glyph, label) in SettingsCategories)
        {
            var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 14 };
            content.Children.Add(new FontIcon { Glyph = glyph, FontSize = 16 });
            content.Children.Add(new TextBlock { Text = label });
            var button = new Button
            {
                Content = content,
                Style = style,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                Padding = new Thickness(18, 10, 18, 10),
                MinHeight = 46,
                FontSize = 15,
                Tag = page,
            };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, $"{label} settings");
            // Moving through the list previews each page, like a console's settings menu.
            button.GotFocus += (_, _) => ShowSettingsPage(page);
            button.Click += (_, _) => ShowSettingsPage(page);
            _settingsButtons[page] = button;
            SettingsNav.Children.Add(button);
        }
        // Coming back from a page lands on that page's own category, never a neighbor that would switch pages.
        SettingsNav.GettingFocus += (_, args) =>
        {
            if (args.NewFocusedElement is Button target && !ReferenceEquals(target, _settingsButtons[_settingsPage])
                && args.OldFocusedElement is DependencyObject old && IsInside(old, SettingsPages))
                args.TrySetNewFocusedElement(_settingsButtons[_settingsPage]);
        };
        _settingsIndicator = new TabIndicator(SettingsIndicatorHost, vertical: true);
        SettingsNav.SizeChanged += (_, _) => MoveSettingsIndicator();
        ShowSettingsPage(_settingsPage, animate: false);
    }

    private static bool IsInside(DependencyObject element, DependencyObject ancestor)
    {
        for (var current = element; current is not null; current = Microsoft.UI.Xaml.Media.VisualTreeHelper.GetParent(current))
            if (ReferenceEquals(current, ancestor))
                return true;
        return false;
    }

    private Border SettingsCard(SettingsPage page) => page switch
    {
        SettingsPage.Apps => AppsCard,
        SettingsPage.Tiling => TilingCard,
        SettingsPage.Bluetooth => BluetoothCard,
        SettingsPage.Windows => WindowsSettingsCard,
        SettingsPage.Appearance => AppearanceCard,
        SettingsPage.Desktop => DesktopCard,
        SettingsPage.Motion => MotionCard,
        SettingsPage.Graphics => GraphicsCard,
        SettingsPage.Sound => SoundCard,
        SettingsPage.Overlay => OverlayCard,
        SettingsPage.Input => InputCard,
        SettingsPage.Display => DisplayCard,
        SettingsPage.Plugins => PluginsCard,
        SettingsPage.About => AboutCard,
        _ => XboxModeCard,
    };

    private void ShowSettingsPage(SettingsPage page, bool animate = true)
    {
        bool changed = page != _settingsPage;
        int direction = Math.Sign((int)page - (int)_settingsPage);
        _settingsPage = page;
        foreach (var (each, button) in _settingsButtons)
        {
            SettingsCard(each).Visibility = Visible(each == page);
            button.Foreground = ThemeBrush(each == page ? "TextFillColorPrimaryBrush" : "HeliosMuted");
        }
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, MoveSettingsIndicator);
        if (changed)
        {
            if (page == SettingsPage.Bluetooth)
                _ = RefreshBluetoothAsync();
            else
                StopBluetoothScan();
        }
        if (page == SettingsPage.About)
            MaybeCheckUpdates(); // A retained About category can be reopened without an animation.
        if (!changed || !animate)
            return;
        var card = SettingsCard(page);
        // Keep the navigation rail fixed and follow its orientation with the incoming page.
        float travel = _preferences.Transition == TransitionStyle.Fade ? 0 : 8 * direction;
        Motion.Enter(card, _settingsNarrow ? new Vector3(travel, 0, 0) : new Vector3(0, travel, 0), 160);
        if (page is SettingsPage.XboxMode or SettingsPage.Display)
            _ = RefreshStartupAsync();
        if (page == SettingsPage.Plugins)
            _ = RenderPluginsAsync();
    }

    private void OpenSettingsPage(SettingsPage page)
    {
        ShowSettingsPage(page);
        Navigate(Screen.Settings, MenuCue.Switch);
    }

    private void MoveSettingsIndicator()
    {
        if (!_settingsButtons.TryGetValue(_settingsPage, out var button) || button.ActualWidth <= 0)
            return;
        var position = button.TransformToVisual(SettingsNav).TransformPoint(new global::Windows.Foundation.Point(0, 0));
        _settingsIndicator.MoveTo((float)position.X, (float)position.Y, (float)button.ActualWidth, (float)button.ActualHeight);
    }

    /// <summary>Below 900 px the sidebar becomes a scrolling row above the page.</summary>
    private void LayoutSettings(bool narrow)
    {
        if (narrow == _settingsNarrow && SettingsNav.Children.Count > 0 && _settingsIndicator is not null)
            return;
        _settingsNarrow = narrow;
        SettingsNav.Orientation = narrow ? Orientation.Horizontal : Orientation.Vertical;
        SettingsNavColumn.Width = narrow ? new GridLength(0) : new GridLength(236);
        SettingsPane.ColumnSpacing = narrow ? 0 : 36;
        Grid.SetColumnSpan(SettingsNavScroll, narrow ? 2 : 1);
        Grid.SetRow(SettingsPages, narrow ? 2 : 1);
        Grid.SetColumn(SettingsPages, narrow ? 0 : 1);
        Grid.SetColumnSpan(SettingsPages, narrow ? 2 : 1);
        SettingsNavScroll.HorizontalScrollMode = narrow ? ScrollMode.Enabled : ScrollMode.Disabled;
        SettingsNavScroll.HorizontalScrollBarVisibility = narrow ? ScrollBarVisibility.Hidden : ScrollBarVisibility.Disabled;
        foreach (var button in _settingsButtons.Values)
            button.HorizontalAlignment = narrow ? HorizontalAlignment.Left : HorizontalAlignment.Stretch;
        if (_settingsIndicator is not null)
            _settingsIndicator.Vertical = !narrow;
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, MoveSettingsIndicator);
    }

    private void UpdateSettingsColors()
    {
        if (_settingsIndicator is not null && ThemeBrush("HeliosChip") is Microsoft.UI.Xaml.Media.SolidColorBrush chip
            && ThemeBrush("HeliosAccent") is Microsoft.UI.Xaml.Media.SolidColorBrush accent)
            _settingsIndicator.SetColors(chip.Color, accent.Color);
    }

    // ---- Motion card ----

    private void BuildMotionRows()
    {
        AddPreferenceRow(MotionRows, "Animation speed",
            ((AnimationSpeed, string)[])[(AnimationSpeed.Relaxed, "Relaxed"), (AnimationSpeed.Standard, "Standard"), (AnimationSpeed.Snappy, "Snappy")],
            preferences => preferences.Speed, (preferences, value) => preferences with { Speed = value });
        AddPreferenceRow(MotionRows, "Motion curve",
            Enum.GetValues<MotionCurve>().Select(curve => (curve, UiPreferences.Label(curve))).ToArray(),
            preferences => preferences.Curve, (preferences, value) => preferences with { Curve = value });
        AddPreferenceRow(MotionRows, "Screen transitions",
            ((TransitionStyle, string)[])[(TransitionStyle.Zoom, UiPreferences.Label(TransitionStyle.Zoom)), (TransitionStyle.Slide, UiPreferences.Label(TransitionStyle.Slide)),
                (TransitionStyle.Fade, UiPreferences.Label(TransitionStyle.Fade))],
            preferences => preferences.Transition, (preferences, value) => preferences with { Transition = value });
        AddPreferenceRow(MotionRows, "Selected tile",
            ((FocusStyle, string)[])[(FocusStyle.Glow, UiPreferences.Label(FocusStyle.Glow)), (FocusStyle.Border, UiPreferences.Label(FocusStyle.Border))],
            preferences => preferences.Focus, (preferences, value) => preferences with { Focus = value });
        AddPreferenceRow(MotionRows, "Selected tile size",
            ((FocusZoom, string)[])[(FocusZoom.Subtle, UiPreferences.Label(FocusZoom.Subtle)), (FocusZoom.Standard, UiPreferences.Label(FocusZoom.Standard)),
                (FocusZoom.Large, UiPreferences.Label(FocusZoom.Large))],
            preferences => preferences.Zoom, (preferences, value) => preferences with { Zoom = value });
        // What Home is: Work (windowed, the desktop; full screen, projects) or Play (the featured game first).
        AddPreferenceRow(AppearanceRows, "Home",
            ((HomeFocus, string)[])[(HomeFocus.Work, "Work (desktop)"), (HomeFocus.Play, "Play (games first)")],
            preferences => preferences.Home, (preferences, value) => preferences with { Home = value }, selectHome: true);
        AddPreferenceRow(SwitcherRows, "Switcher style",
            ((SwitcherStyle, string)[])[(SwitcherStyle.Ring, "Ring of icons"), (SwitcherStyle.Frames, "Frames")],
            preferences => preferences.Switcher, (preferences, value) => preferences with { Switcher = value });
        AddPreferenceRow(TilingRows, "Layout",
            ((TilingLayout, string)[])[(TilingLayout.Dwindle, TilingPolicy.Label(TilingLayout.Dwindle)), (TilingLayout.Master, TilingPolicy.Label(TilingLayout.Master)),
                (TilingLayout.Columns, TilingPolicy.Label(TilingLayout.Columns))],
            preferences => preferences.Layout, (preferences, value) => preferences with { Layout = value });
        AddPreferenceRow(TilingRows, "Gaps",
            ((TilingGaps, string)[])[(TilingGaps.None, TilingPolicy.Label(TilingGaps.None)), (TilingGaps.Small, TilingPolicy.Label(TilingGaps.Small)),
                (TilingGaps.Medium, TilingPolicy.Label(TilingGaps.Medium)), (TilingGaps.Large, TilingPolicy.Label(TilingGaps.Large))],
            preferences => preferences.Gaps, (preferences, value) => preferences with { Gaps = value });
        TilingShortcuts.Text = TilingPolicy.Shortcuts;
        AddPreferenceRow(DesktopRows, "Clock",
            ((ClockFace, string)[])[(ClockFace.Grand, ShellWidgets.Label(ClockFace.Grand)), (ClockFace.Stacked, ShellWidgets.Label(ClockFace.Stacked)),
                (ClockFace.Minimal, ShellWidgets.Label(ClockFace.Minimal))],
            preferences => preferences.Clock, (preferences, value) => preferences with { Clock = value });
        AddPreferenceRow(DesktopRows, "Bar",
            ((BarStyle, string)[])[(BarStyle.Islands, ShellWidgets.Label(BarStyle.Islands)), (BarStyle.Rail, ShellWidgets.Label(BarStyle.Rail)),
                (BarStyle.Kairos, ShellWidgets.Label(BarStyle.Kairos))],
            preferences => preferences.Bar, (preferences, value) => preferences with { Bar = value });
        // Tile labels belong with the other appearance choices.
        AddPreferenceRow(AppearanceRows, "Tile labels",
            ((TileLabels, string)[])[(TileLabels.Always, UiPreferences.Label(TileLabels.Always)), (TileLabels.Focused, UiPreferences.Label(TileLabels.Focused))],
            preferences => preferences.Labels, (preferences, value) => preferences with { Labels = value });
    }

    private void AddPreferenceRow<T>(Panel target, string label, IReadOnlyList<(T Value, string Text)> options,
        Func<UiPreferences, T> read, Func<UiPreferences, T, UiPreferences> write, bool selectHome = false)
    {
        // Long option sets (the six motion curves) wrap into lines of three so they fit a narrow page.
        var group = new StackPanel { Spacing = 8 };
        StackPanel row = null!;
        var buttons = new List<(T Value, Button Button)>();
        foreach (var (value, text) in options)
        {
            if (buttons.Count % (options.Count > 4 ? 3 : options.Count) == 0)
                group.Children.Add(row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 });
            var button = new Button { Content = text, Style = AppResources.Get<Style>("HeliosPill") };
            button.Click += (_, _) =>
            {
                var next = write(_preferences, value);
                if (next == _preferences && !(selectHome && _requestedPlayHome))
                    return;
                ApplyPreferences(next, persist: next != _preferences, selectHome: selectHome);
                PlayMenuSound(MenuCue.Confirm);
            };
            buttons.Add((value, button));
            row.Children.Add(button);
        }
        _preferenceRenderers.Add(() => RenderOptions(label, buttons, read(_preferences)));
        target.Children.Add(OptionGroup(label, group.Children.Count == 1 ? Detach(group, row) : group));

        static UIElement Detach(Panel parent, UIElement child)
        {
            parent.Children.Remove(child);
            return child;
        }
    }

    private void RenderPreferences()
    {
        _renderingPreferences = true;
        foreach (var render in _preferenceRenderers)
            render();
        var preferences = _preferences;
        Clock24Toggle.IsOn = preferences.Clock24Hour;
        BatteryToggle.IsOn = preferences.ShowBattery;
        SweepToggle.IsOn = preferences.LightSweep;
        AnchorToggle.IsOn = preferences.AnchoredShelves;
        HoverToggle.IsOn = preferences.HoverFeature;
        ParticlesToggle.IsOn = preferences.Particles;
        LivingToggle.IsOn = preferences.LivingBackground;
        HdrGamesToggle.IsOn = preferences.HdrForGames;
        HdrBlackToggle.IsOn = preferences.HdrBlackLevel;
        SoundsToggle.IsOn = preferences.Sounds;
        TilingToggle.IsOn = preferences.Tiling;
        TilingDesktopToggle.IsOn = preferences.TilingOnDesktop;
        FocusBorderToggle.IsOn = preferences.FocusBorder;
        WidgetMediaToggle.IsOn = preferences.WidgetMedia;
        WidgetSystemToggle.IsOn = preferences.WidgetSystem;
        WidgetCalendarToggle.IsOn = preferences.WidgetCalendar;
        WidgetGamesToggle.IsOn = preferences.WidgetGames;
        WidgetNightToggle.IsOn = preferences.WidgetNight;
        ShellInWindowToggle.IsOn = preferences.ShellInWindow;
        MatchWallpaperToggle.IsOn = preferences.MatchWallpaper;
        LayoutMotionToggle.IsOn = preferences.LayoutMotion;
        ParallaxToggle.IsOn = preferences.Parallax;
        RenderTilingStatus();
        BrightnessSlider.Value = preferences.BackgroundBrightness;
        BrightnessText.Text = $"{preferences.BackgroundBrightness}%";
        VolumeSlider.Value = preferences.SoundVolume;
        VolumeSlider.IsEnabled = preferences.Sounds;
        VolumeText.Text = $"{preferences.SoundVolume}%";
        MotionMessage.Visibility = Visible(!_graphics.Profile.Motion);
        // Explain effects the quality level or Windows rules out even though the switch is on.
        var level = GraphicsProfile.For(_graphics.Quality, _graphics.Profile.Motion, true);
        string? effects = !_graphics.Profile.Motion
            ? "Particles and the living background need Animation effects, which are off in Windows."
            : level.Particles == 0 ? "Particles and the living background are off at Performance quality. Choose Balanced or Ultra to use them."
            : null;
        EffectsMessage.Text = effects ?? string.Empty;
        EffectsMessage.Visibility = Visible(effects is not null);
        RenderHdr();
        _renderingPreferences = false;
    }

    private void PreferenceToggled(object sender, RoutedEventArgs args)
    {
        if (_renderingPreferences)
            return;
        var p = _preferences;
        var next = sender switch
        {
            _ when ReferenceEquals(sender, Clock24Toggle) => p with { Clock24Hour = Clock24Toggle.IsOn },
            _ when ReferenceEquals(sender, BatteryToggle) => p with { ShowBattery = BatteryToggle.IsOn },
            _ when ReferenceEquals(sender, SweepToggle) => p with { LightSweep = SweepToggle.IsOn },
            _ when ReferenceEquals(sender, AnchorToggle) => p with { AnchoredShelves = AnchorToggle.IsOn },
            _ when ReferenceEquals(sender, HoverToggle) => p with { HoverFeature = HoverToggle.IsOn },
            _ when ReferenceEquals(sender, ParticlesToggle) => p with { Particles = ParticlesToggle.IsOn },
            _ when ReferenceEquals(sender, LivingToggle) => p with { LivingBackground = LivingToggle.IsOn },
            _ when ReferenceEquals(sender, HdrGamesToggle) => p with { HdrForGames = HdrGamesToggle.IsOn },
            _ when ReferenceEquals(sender, HdrBlackToggle) => p with { HdrBlackLevel = HdrBlackToggle.IsOn },
            _ when ReferenceEquals(sender, SoundsToggle) => p with { Sounds = SoundsToggle.IsOn },
            _ when ReferenceEquals(sender, TilingToggle) => p with { Tiling = TilingToggle.IsOn },
            _ when ReferenceEquals(sender, TilingDesktopToggle) => p with { TilingOnDesktop = TilingDesktopToggle.IsOn },
            _ when ReferenceEquals(sender, FocusBorderToggle) => p with { FocusBorder = FocusBorderToggle.IsOn },
            _ when ReferenceEquals(sender, WidgetMediaToggle) => p with { WidgetMedia = WidgetMediaToggle.IsOn },
            _ when ReferenceEquals(sender, WidgetSystemToggle) => p with { WidgetSystem = WidgetSystemToggle.IsOn },
            _ when ReferenceEquals(sender, WidgetCalendarToggle) => p with { WidgetCalendar = WidgetCalendarToggle.IsOn },
            _ when ReferenceEquals(sender, WidgetGamesToggle) => p with { WidgetGames = WidgetGamesToggle.IsOn },
            _ when ReferenceEquals(sender, WidgetNightToggle) => p with { WidgetNight = WidgetNightToggle.IsOn },
            _ when ReferenceEquals(sender, ShellInWindowToggle) => p with { ShellInWindow = ShellInWindowToggle.IsOn },
            _ when ReferenceEquals(sender, MatchWallpaperToggle) => p with { MatchWallpaper = MatchWallpaperToggle.IsOn },
            _ when ReferenceEquals(sender, LayoutMotionToggle) => p with { LayoutMotion = LayoutMotionToggle.IsOn },
            _ when ReferenceEquals(sender, ParallaxToggle) => p with { Parallax = ParallaxToggle.IsOn },
            _ => p,
        };
        if (next != p)
        {
            ApplyPreferences(next, persist: true);
            PlayMenuSound(MenuCue.Confirm);
        }
    }

    private void BrightnessChanged(object sender, RangeBaseValueChangedEventArgs args)
    {
        if (_renderingPreferences || BrightnessText is null)
            return;
        int value = (int)Math.Round(args.NewValue);
        BrightnessText.Text = $"{value}%";
        if (value != _preferences.BackgroundBrightness)
            ApplyPreferences(_preferences with { BackgroundBrightness = value }, persist: true);
    }

    private void VolumeChanged(object sender, RangeBaseValueChangedEventArgs args)
    {
        if (_renderingPreferences || VolumeText is null)
            return;
        int value = (int)Math.Round(args.NewValue);
        VolumeText.Text = $"{value}%";
        if (value != _preferences.SoundVolume)
        {
            ApplyPreferences(_preferences with { SoundVolume = value }, persist: true);
            // One sample at the settled volume once the slider stops moving.
            _volumeSample ??= CreateVolumeSampleTimer();
            _volumeSample.Stop();
            _volumeSample.Start();
        }
    }

    private DispatcherQueueTimer CreateVolumeSampleTimer()
    {
        var timer = DispatcherQueue.CreateTimer();
        timer.Interval = TimeSpan.FromMilliseconds(180);
        timer.IsRepeating = false;
        timer.Tick += (_, _) => PlayMenuSound(MenuCue.Move);
        return timer;
    }

    private void ResetPreferencesClicked(object sender, RoutedEventArgs args)
    {
        ApplyPreferences(UiPreferences.Default, persist: true, selectHome: true);
        Status.Text = "Motion, sound and display options reset";
    }
}
