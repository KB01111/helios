using Helios.Library;
using Helios_Launcher.Graphics;
using System.Runtime.InteropServices;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.UI.ViewManagement;
using WinRT.Interop;

namespace Helios_Launcher;

/// <summary>Console themes: Home layouts, tile shapes, corners, accent and background, applied live.</summary>
public sealed partial class Dashboard
{
    private const string ThemeSetting = "theme";
    private const string AccentRevisionSetting = "accentRevision";
    private const long MaxPictureBytes = 25 * 1024 * 1024;
    private static readonly string WorkWallpaper = Path.Combine(AppContext.BaseDirectory, "Assets", "WorkWallpaper.jpg");
    private readonly AccessibilitySettings _accessibility = new();
    private bool _highContrast;

    private ConsoleTheme _theme = ConsoleTheme.Default;
    private double _backdropOpacity = .55;
    private global::Windows.Foundation.Size _size = new(1440, 900);
    private readonly List<Action> _appearanceRenderers = [];
    private bool _renderingAppearance;

    private TileStyle HomeTileStyle => TileStyle.For(_theme, _theme.Layout);
    private TileStyle GridTileStyle => TileStyle.For(_theme, HomeLayout.Grid);
    private bool WorkWallpaperVisible => ShellWorkHome && _screen == Screen.Home;
    private bool HideXboxArtwork => _shellHome && _highContrast;

    private void ObserveContrastSettings()
    {
        try
        {
            _accessibility.HighContrastChanged += ContrastSettingsChanged;
        }
        catch (Exception error) when (error is COMException or InvalidCastException)
        {
            // Some WinRT environments refuse this event. Activation and navigation still read the current setting.
            System.Diagnostics.Debug.WriteLine(error);
        }
    }

    private void ContrastSettingsChanged(AccessibilitySettings sender, object args) => DispatcherQueue.TryEnqueue(() =>
    {
        if (_closed)
            return;
        // Read it whether or not the shell is showing: the dock's selected pill picks its brushes from it.
        ReadContrastSettings();
        RenderWorkspaces();
        // These copy theme brushes when they are drawn, so they are redrawn for the new contrast theme.
        UpdateTabColors();
        RenderShellLayout();
        ApplyBackdrop(_pendingBackdrop);
    });

    private void ReadContrastSettings()
    {
        try
        {
            _highContrast = _accessibility.HighContrast;
        }
        catch (Exception error) when (error is COMException or InvalidCastException)
        {
            // WinUI continues to resolve its own system brushes if the optional query is unavailable.
            System.Diagnostics.Debug.WriteLine(error);
        }
    }

    private void ApplyTheme(ConsoleTheme theme, bool persist)
    {
        if (persist && theme != _theme)
            PlayMenuSound(MenuCue.Confirm);
        _theme = theme;
        _wallpaperAccentPath = null; // A wallpaper-matched accent is taken again from the new backdrop.
        _wallpaperAccentRequest++; // Discard any extraction still pending for the previous backdrop.
        ApplyAccentColor(theme.Accent);
        ApplyLayout();
        ApplyLayoutMetrics();
        _backdropPath = "\0"; // Force the backdrop to re-evaluate for the new mode.
        ApplyBackdrop(_screen == Screen.Details ? _selected : ShellPlayHome && _screen == Screen.Home ? _playGame : _featured);
        if (_preferences.MatchWallpaper && _screen is not (Screen.Home or Screen.Details))
            ApplyWallpaperAccent(); // ApplyBackdrop matches only on Home; Settings shows the same wallpaper.
        if (_ready)
        {
            ShowHome();
            ShowLibrary();
        }
        RenderAppearance();
        if (persist && _store is { } store)
            _ = SaveAccentRevisionAsync(store, theme);
        if (persist)
            WriteShellTheme(theme.Accent); // theme.json is shared with the GPUI desktop shell.
    }

    /// <summary>
    /// The saved theme, moved once to the current default accent when it was saved under an older revision (the
    /// dark blue default replaced amber). <paramref name="adopt"/> says the move (or just the revision) needs saving.
    /// </summary>
    internal static ConsoleTheme? SavedTheme(string? json, string? revision, out bool adopt)
    {
        var theme = ConsoleTheme.FromJson(json);
        adopt = revision != ConsoleTheme.AccentRevision.ToString(System.Globalization.CultureInfo.InvariantCulture);
        return adopt ? theme?.AdoptDefaultAccent() : theme;
    }

    private async Task SaveAccentRevisionAsync(LibraryStore store, ConsoleTheme? theme)
    {
        if (theme is not null && !await SaveSettingAsync(store, ThemeSetting, theme.ToJson(), "theme"))
            return;
        await SaveSettingAsync(store, AccentRevisionSetting,
            ConsoleTheme.AccentRevision.ToString(System.Globalization.CultureInfo.InvariantCulture), "theme");
    }

    /// <summary>Drops a wallpaper-accent extraction still in flight (Helios left the foreground, or closed).</summary>
    private void CancelWallpaperAccentLoad()
    {
        _wallpaperAccentRequest++;
        _wallpaperAccentPath = null; // Taken again from the wallpaper next time.
    }

    private void RenderArtworkVisibility()
    {
        var visibility = Visible(!HideXboxArtwork);
        BackdropHost.Visibility = visibility;
        ScrimSide.Visibility = visibility;
        ScrimVertical.Visibility = visibility;
        AmbientHost.Visibility = visibility;
        ParticleHost.Visibility = visibility;
    }

    private enum AccentRole { Fill, Hover, Pressed, Text, OnAccent, Focus, Soft }

    /// <summary>
    /// Every brush in App.xaml's dark theme that wears the accent: Helios's own, and WinUI's lightweight-styling keys
    /// for toggles, progress and sliders, which otherwise take the Windows accent colour.
    /// </summary>
    private static readonly (string Key, AccentRole Role)[] AccentBrushKeys =
    [
        ("HeliosAccent", AccentRole.Fill), ("HeliosAccentSecondary", AccentRole.Hover), ("HeliosAccentTertiary", AccentRole.Pressed),
        ("HeliosAccentText", AccentRole.Text), ("HeliosOnAccent", AccentRole.OnAccent), ("HeliosAccentSoft", AccentRole.Soft),
        ("AccentFillColorDefaultBrush", AccentRole.Fill), ("AccentFillColorSecondaryBrush", AccentRole.Hover),
        ("AccentFillColorTertiaryBrush", AccentRole.Pressed), ("AccentTextFillColorPrimaryBrush", AccentRole.Text),
        ("TextOnAccentFillColorPrimaryBrush", AccentRole.OnAccent),
        ("ProgressBarForeground", AccentRole.Fill), ("ProgressRingForegroundThemeBrush", AccentRole.Fill),
        ("ToggleSwitchFillOn", AccentRole.Fill), ("ToggleSwitchFillOnPointerOver", AccentRole.Hover),
        ("ToggleSwitchFillOnPressed", AccentRole.Pressed), ("ToggleSwitchKnobFillOn", AccentRole.OnAccent),
        ("ToggleSwitchKnobFillOnPointerOver", AccentRole.OnAccent), ("ToggleSwitchKnobFillOnPressed", AccentRole.OnAccent),
        ("SliderTrackValueFill", AccentRole.Fill), ("SliderTrackValueFillPointerOver", AccentRole.Fill),
        ("SliderTrackValueFillPressed", AccentRole.Fill), ("SliderThumbBackground", AccentRole.Fill),
        ("SliderThumbBackgroundPointerOver", AccentRole.Hover), ("SliderThumbBackgroundPressed", AccentRole.Pressed),
        ("SystemControlFocusVisualPrimaryBrush", AccentRole.Focus),
    ];

    /// <summary>Restyles everything that wears the accent: brushes, the tab pill, the switcher ring, the tiling border.</summary>
    private void ApplyAccentColor(string accent)
    {
        ApplyAccent(accent);
        ApplyTiling(); // The focused window's border wears the accent.
        UpdateTabColors();
        UpdateRingColor();
    }
    private static void ApplyAccent(string accent)
    {
        if (!ConsoleTheme.TryParseColor(accent, out var rgb))
            return;
        var text = ConsoleTheme.ReadableOnBase(rgb);
        // Brushes are shared through ThemeResource, so changing their color restyles every control at once.
        var fill = ColorHelper.FromArgb(255, rgb.R, rgb.G, rgb.B);
        var hover = ColorHelper.FromArgb(0xE6, rgb.R, rgb.G, rgb.B);
        var pressed = ColorHelper.FromArgb(0xCC, rgb.R, rgb.G, rgb.B);
        var soft = ColorHelper.FromArgb(0x47, rgb.R, rgb.G, rgb.B);
        var readable = ColorHelper.FromArgb(255, text.R, text.G, text.B);
        var onAccent = ConsoleTheme.PrefersDarkText(rgb) ? ColorHelper.FromArgb(255, 7, 12, 24) : Colors.White;
        // The focus ring must stand out from the accent fill it often surrounds: the readable tint, lifted further.
        var focus = ColorHelper.FromArgb(255, Lighten(text.R), Lighten(text.G), Lighten(text.B));
        foreach (var dark in DarkDictionaries())
        {
            foreach (var (key, role) in AccentBrushKeys)
            {
                SetColor(dark, key, role switch
                {
                    AccentRole.Hover => hover,
                    AccentRole.Pressed => pressed,
                    AccentRole.Text => readable,
                    AccentRole.OnAccent => onAccent,
                    AccentRole.Focus => focus,
                    AccentRole.Soft => soft,
                    _ => fill,
                });
            }
        }

        // The widgets' corner glow is a pool of the accent mixed into their navy glass.
        foreach (var dark in DarkDictionaries())
            if (dark.TryGetValue("HeliosWidgetFill", out object? glow) && glow is RadialGradientBrush radial && radial.GradientStops.Count > 0)
                radial.GradientStops[0].Color = ColorHelper.FromArgb(0xD2, Mix(17, rgb.R), Mix(27, rgb.G), Mix(48, rgb.B));

        static byte Mix(byte navy, byte accent) => (byte)(navy + (accent - navy) * 0.22);
        static byte Lighten(byte value) => (byte)(value + (255 - value) * 0.2);
        static void SetColor(ResourceDictionary dictionary, string key, global::Windows.UI.Color color)
        {
            if (dictionary.TryGetValue(key, out object? value) && value is SolidColorBrush brush)
                brush.Color = color;
        }
    }

    /// <summary>
    /// The dark theme dictionaries that hold accent brushes: the app's own (Helios brushes) and the one merged after
    /// XamlControlsResources (WinUI's accent keys). XamlControlsResources itself is left alone.
    /// </summary>
    private static IEnumerable<ResourceDictionary> DarkDictionaries()
    {
        var resources = Application.Current.Resources;
        foreach (var dictionary in resources.MergedDictionaries.Where(merged => merged is not XamlControlsResources).Prepend(resources))
        {
            if (dictionary.ThemeDictionaries.TryGetValue("Dark", out object? dark) && dark is ResourceDictionary theme)
                yield return theme;
        }
    }

    /// <summary>Theme-dependent structure: shelf arrangement and the library grid.</summary>
    private void ApplyLayout()
    {
        var home = HomeTileStyle;
        var grid = GridTileStyle;
        bool wrap = _theme.Layout == HomeLayout.Grid;
        ShelfScroll.HorizontalScrollMode = wrap ? ScrollMode.Disabled : ScrollMode.Enabled;
        ShelfScroll.HorizontalScrollBarVisibility = wrap ? ScrollBarVisibility.Disabled : ScrollBarVisibility.Hidden;
        Shelf.Layout = wrap
            ? new UniformGridLayout { MinItemWidth = home.Width, MinItemHeight = home.Height, MinColumnSpacing = 20, MinRowSpacing = 24 }
            : new StackLayout { Orientation = Orientation.Horizontal, Spacing = _theme.Layout == HomeLayout.Shelves ? 20 : 16 };
        GameGrid.Layout = new UniformGridLayout { MinItemWidth = grid.Width, MinItemHeight = grid.Height, MinColumnSpacing = 20, MinRowSpacing = 24 };
        ApplyHeroVisibility();
        HeroDescription.Visibility = Visible(_theme.Layout != HomeLayout.Cinema);
        ScrimSide.Opacity = _theme.Layout == HomeLayout.Cinema ? .55 : 1;
        _backdropOpacity = _theme.Layout switch
        {
            HomeLayout.Spotlight => .7,
            HomeLayout.Cinema => .92,
            HomeLayout.Grid => .35,
            _ => .55,
        };
        ApplyBackdropBrightness();
        UpdateBlur();
    }

    /// <summary>Size- and theme-dependent metrics, re-run on every resize.</summary>
    private void ApplyLayoutMetrics()
    {
        double width = _size.Width, height = _size.Height;
        bool narrow = width < 900;
        Hints.Visibility = Visible(_theme.ShowHints && width >= 760);
        RenderShellLayout();

        double gutter = narrow ? 16 : 40;
        double gamesHeight = LayoutHomeShelf(ShelfScroll, Shelf, HomeTileStyle, gutter);
        double appsHeight = LayoutHomeShelf(AppsScroll, AppsShelf, AppTileStyle, gutter);
        LayoutHomeShelf(FavoritesScroll, Favorites, HomeTileStyle, gutter);

        // Header, footer, shelf label and page padding take about 221 px.
        double room = height - 221 - gamesHeight - (AppsRow.Visibility == Visibility.Visible ? 34 + appsHeight : 0);
        // Xbox Play keeps the "Jump back in" shelf above the dock on handhelds, so its hero may get shorter.
        HeroArea.Height = ShellPlayHome ? Math.Clamp(room - 64, 200, 450)
            : _theme.Layout == HomeLayout.Shelves ? Math.Clamp(room, 180, 460) : Math.Max(180, room);
        double title = _theme.Layout switch
        {
            HomeLayout.Spotlight => 76,
            HomeLayout.Cinema => 44,
            _ => 56,
        };
        // Shrink big display titles when the hero is short (handhelds) so the source label never clips.
        title = Math.Min(title, Math.Max(34, HeroArea.Height / 4.2));
        HeroTitle.FontSize = narrow ? Math.Min(title, 38) : title;
        HeroTitle.LineHeight = HeroTitle.FontSize * 1.1;
        SizeDesktop();
    }

    private double LayoutHomeShelf(ScrollViewer scroll, ItemsRepeater shelf, TileStyle tile, double gutter)
    {
        var insets = TileEffects.FocusInsets(tile.Width, tile.Height, _preferences.FocusScale, _preferences.Focus == FocusStyle.Glow);
        double bleed = Math.Min(gutter, insets.Left);
        scroll.Margin = new Thickness(-bleed, 0, -bleed, 0);
        shelf.Margin = insets;
        return tile.Height + insets.Top + insets.Bottom;
    }

    private void ApplyHeroVisibility() =>
        HeroArea.Visibility = Visible(EffectiveHome == HomeFocus.Play && (ShellPlayHome || _theme.Layout != HomeLayout.Grid));

    // ---- Settings: Appearance card ----

    private void BuildAppearance()
    {
        AddOptionRow("Theme", ConsoleTheme.Presets.Select(preset => (preset.Name, preset.Name)).ToList(),
            theme => theme.Name,
            (theme, name) => ConsoleTheme.Presets.First(preset => preset.Name == name)
                with { ShowHints = theme.ShowHints, ShowClock = theme.ShowClock });
        AddOptionRow("Home layout",
            [(HomeLayout.Shelves, "Shelves"), (HomeLayout.Spotlight, "Spotlight"), (HomeLayout.Cinema, "Cinema"), (HomeLayout.Grid, "Grid")],
            theme => theme.Layout, (theme, value) => theme with { Layout = value, Name = "Custom" });
        AddOptionRow("Tiles",
            [(TileShape.Landscape, "Landscape"), (TileShape.Portrait, "Covers"), (TileShape.Square, "Square")],
            theme => theme.Shape, (theme, value) => theme with { Shape = value, Name = "Custom" });
        AddOptionRow("Corners",
            [(CornerStyle.Square, "Sharp"), (CornerStyle.Soft, "Soft"), (CornerStyle.Round, "Round")],
            theme => theme.Corners, (theme, value) => theme with { Corners = value, Name = "Custom" });
        AddAccentRow();
        AddBackgroundRow();
    }

    private void AddOptionRow<T>(string label, IReadOnlyList<(T Value, string Text)> options,
        Func<ConsoleTheme, T> read, Func<ConsoleTheme, T, ConsoleTheme> write)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var buttons = new List<(T Value, Button Button)>();
        foreach (var (value, text) in options)
        {
            var button = new Button { Content = text, Style = AppResources.Get<Style>("HeliosPill") };
            button.Click += (_, _) =>
            {
                var next = write(_theme, value);
                if (next == _theme)
                    return;
                ApplyTheme(next, persist: true);
                PlayMenuSound(MenuCue.Confirm);
            };
            buttons.Add((value, button));
            row.Children.Add(button);
        }
        _appearanceRenderers.Add(() => RenderOptions(label, buttons, read(_theme)));
        AppearanceRows.Children.Add(OptionGroup(label, row));
    }

    private static void RenderOptions<T>(string label, List<(T Value, Button Button)> buttons, T current)
    {
        foreach (var (value, button) in buttons)
        {
            bool selected = EqualityComparer<T>.Default.Equals(current, value);
            StyleChip(button, selected);
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button,
                $"{label}: {button.Content}{(selected ? ", selected" : string.Empty)}");
        }
    }

    private void AddAccentRow()
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10 };
        var swatches = new List<(string Hex, Button Button)>();
        foreach (string hex in ConsoleTheme.AccentSwatches)
        {
            var button = Swatch(hex);
            button.Click += (_, _) => ApplyTheme(_theme with { Accent = hex, Name = "Custom" }, persist: true);
            swatches.Add((hex, button));
            row.Children.Add(button);
        }
        _appearanceRenderers.Add(() => RenderSwatches(swatches, _theme.Accent));
        AppearanceRows.Children.Add(OptionGroup("Accent", row));
    }

    private static void RenderSwatches(List<(string Hex, Button Button)> swatches, string accent)
    {
        foreach (var (hex, button) in swatches)
        {
            bool selected = string.Equals(accent, hex, StringComparison.OrdinalIgnoreCase);
            button.BorderThickness = new Thickness(selected ? 3 : 0);
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, $"Accent color {hex}{(selected ? ", selected" : string.Empty)}");
        }
    }

    private static Button Swatch(string hex)
    {
        ConsoleTheme.TryParseColor(hex, out var rgb);
        return new Button
        {
            Style = AppResources.Get<Style>("HeliosPill"),
            Width = 44,
            Height = 44,
            MinHeight = 44,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(22),
            Background = new SolidColorBrush(ColorHelper.FromArgb(255, rgb.R, rgb.G, rgb.B)),
            BorderBrush = new SolidColorBrush(Colors.White),
        };
    }

    private void AddBackgroundRow()
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var style = AppResources.Get<Style>("HeliosPill");
        var art = new Button { Content = "Game art", Style = style };
        var solid = new Button { Content = "Solid", Style = style };
        var picture = new Button { Content = "Your picture…", Style = style };
        art.Click += (_, _) => ApplyTheme(_theme with { Backdrop = BackdropStyle.GameArt, Name = "Custom" }, persist: true);
        solid.Click += (_, _) => ApplyTheme(_theme with { Backdrop = BackdropStyle.Solid, Name = "Custom" }, persist: true);
        picture.Click += ChoosePictureClicked;
        row.Children.Add(art);
        row.Children.Add(solid);
        row.Children.Add(picture);
        _appearanceRenderers.Add(() =>
        {
            StyleChip(art, _theme.Backdrop == BackdropStyle.GameArt);
            StyleChip(solid, _theme.Backdrop == BackdropStyle.Solid);
            StyleChip(picture, _theme.Backdrop == BackdropStyle.Picture);
        });
        AppearanceRows.Children.Add(OptionGroup("Background", row));
    }

    private StackPanel OptionGroup(string label, UIElement row)
    {
        var group = new StackPanel { Spacing = 8 };
        group.Children.Add(new TextBlock
        {
            Text = label,
            FontSize = 13,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            Foreground = ThemeBrush("HeliosMuted"),
        });
        var scroll = new ScrollViewer
        {
            Content = row,
            HorizontalScrollMode = ScrollMode.Enabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Hidden,
            VerticalScrollMode = ScrollMode.Disabled,
            VerticalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Padding = new Thickness(4, 4, 4, 4),
            Margin = new Thickness(-4, 0, -4, 0),
        };
        scroll.Loaded += MenuScrollLoaded;
        group.Children.Add(scroll);
        return group;
    }

    private void RenderAppearance()
    {
        _renderingAppearance = true;
        foreach (var render in _appearanceRenderers)
            render();
        HintsToggle.IsOn = _theme.ShowHints;
        ClockToggle.IsOn = _theme.ShowClock;
        _renderingAppearance = false;
    }

    private static void StyleChip(Button chip, bool selected)
    {
        chip.Background = selected ? ThemeBrush("HeliosAccent") : ThemeBrush("HeliosChip");
        chip.Foreground = selected ? ThemeBrush("HeliosOnAccent") : ThemeBrush("TextFillColorPrimaryBrush");
    }

    private void HintsChanged(object sender, RoutedEventArgs args)
    {
        if (!_renderingAppearance)
            ApplyTheme(_theme with { ShowHints = HintsToggle.IsOn }, persist: true);
    }

    private void ClockChanged(object sender, RoutedEventArgs args)
    {
        if (!_renderingAppearance)
            ApplyTheme(_theme with { ShowClock = ClockToggle.IsOn }, persist: true);
    }

    private async void ChoosePictureClicked(object sender, RoutedEventArgs args)
    {
        if (_picking)
            return;
        _picking = true;
        try
        {
            var picker = new FileOpenPicker { SuggestedStartLocation = PickerLocationId.PicturesLibrary, ViewMode = PickerViewMode.Thumbnail };
            foreach (string type in (string[])[".jpg", ".jpeg", ".png", ".webp", ".bmp"])
                picker.FileTypeFilter.Add(type);
            InitializeWithWindow.Initialize(picker, WindowNative.GetWindowHandle(_window));
            var file = await picker.PickSingleFileAsync();
            if (file is null)
                return;
            if ((await file.GetBasicPropertiesAsync()).Size > MaxPictureBytes)
                throw new InvalidOperationException("Choose a picture smaller than 25 MB.");
            // Keep a private copy so the background survives the original being moved or deleted.
            var folder = await StorageFolder.GetFolderFromPathAsync(_window.DataDirectory);
            var backgrounds = await folder.CreateFolderAsync("backgrounds", CreationCollisionOption.OpenIfExists);
            var copy = await file.CopyAsync(backgrounds, $"background{file.FileType.ToLowerInvariant()}", NameCollisionOption.GenerateUniqueName);
            ApplyTheme(_theme with { Backdrop = BackdropStyle.Picture, Picture = copy.Path, Name = "Custom" }, persist: true);
            Status.Text = "Background picture set";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not use that picture. {error.Message}";
        }
        finally
        {
            _picking = false;
        }
    }

    private async void ExportThemeClicked(object sender, RoutedEventArgs args)
    {
        if (_picking)
            return;
        _picking = true;
        try
        {
            var picker = new FileSavePicker { SuggestedFileName = $"{_theme.Name}.helios-theme", SuggestedStartLocation = PickerLocationId.DocumentsLibrary };
            picker.FileTypeChoices.Add("Helios theme", [".json"]);
            InitializeWithWindow.Initialize(picker, WindowNative.GetWindowHandle(_window));
            var file = await picker.PickSaveFileAsync();
            if (file is null)
                return;
            await FileIO.WriteTextAsync(file, _theme.ToJson());
            Status.Text = $"Theme exported to {file.Name}";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not export the theme. {error.Message}";
        }
        finally
        {
            _picking = false;
        }
    }

    private async void ImportThemeClicked(object sender, RoutedEventArgs args)
    {
        if (_picking)
            return;
        _picking = true;
        try
        {
            var picker = new FileOpenPicker { SuggestedStartLocation = PickerLocationId.DocumentsLibrary };
            picker.FileTypeFilter.Add(".json");
            InitializeWithWindow.Initialize(picker, WindowNative.GetWindowHandle(_window));
            var file = await picker.PickSingleFileAsync();
            if (file is null)
                return;
            if ((await file.GetBasicPropertiesAsync()).Size > 16 * 1024)
                throw new InvalidOperationException("That file is too large to be a Helios theme.");
            var theme = ConsoleTheme.FromJson(await FileIO.ReadTextAsync(file))
                ?? throw new InvalidOperationException("That file is not a Helios theme.");
            if (theme.Picture is not null && !File.Exists(theme.Picture))
                theme = theme with { Picture = null, Backdrop = BackdropStyle.GameArt };
            ApplyTheme(theme, persist: true);
            Status.Text = $"Theme {theme.Name} applied";
        }
        catch (Exception error) when (IsLocalError(error))
        {
            Status.Text = $"Could not import the theme. {error.Message}";
        }
        finally
        {
            _picking = false;
        }
    }
}
