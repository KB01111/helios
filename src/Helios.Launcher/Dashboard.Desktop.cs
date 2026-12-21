using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using WinRT.Interop;

namespace Helios_Launcher;

/// <summary>
/// The desktop Home (Settings > Appearance > Home > Desktop): icons on the wallpaper for the selected workspace (or
/// up to 48 available apps), widgets on the right (time, media, recent games, workspace plugin widgets), and a dock
/// with search, workspaces and apps that have windows open. The dock only reads windows while the desktop is on screen
/// and Helios is in front, so it costs nothing while a game or an app is in use.
/// </summary>
public sealed partial class Dashboard
{
    private const double DesktopIconSize = 48;
    private const double DesktopWidgetBreakpoint = 900;
    private static readonly TileStyle RecentTileStyle = new(160, 90, 12, TileShape.Landscape);
    private const int SparkSamples = 40;

    private DispatcherQueueTimer? _dockRefresh;
    private (string Key, TaskWindow Window)[]? _dockSignature;
    private int _dockGeneration;
    private DispatcherQueueTimer? _systemSample;
    private readonly SystemReadings _systemReadings = new();
    private readonly StatsHistory _cpuHistory = new(SparkSamples);
    private readonly StatsHistory _netHistory = new(SparkSamples);
    private DateOnly _calendarDay;
    private RingGauge _cpuRing = null!;
    private RingGauge _memoryRing = null!;
    private RingGauge _diskRing = null!;
    private RingGauge _dayRing = null!;
    private string? _wallpaperAccentPath;
    private int _wallpaperAccentRequest;

    /// <summary>
    /// Home is the desktop rather than the console shelves. When Helios fills the screen it stands in for the Windows
    /// desktop, so Work is this desktop (with Projects as a widget) and Play is the console home. Windowed, Settings >
    /// Appearance > Home picks one.
    /// </summary>
    private bool DesktopHome => EffectiveHome == HomeFocus.Work;

    private bool DesktopShowing => DesktopHome && _screen == Screen.Home;

    private bool NarrowDesktop => _size.Width is > 0 and < DesktopWidgetBreakpoint;

    private bool UseCompactProjects => _shellHome && NarrowDesktop;

    private void InitializeDesktop()
    {
        _dockRefresh = DispatcherQueue.CreateTimer();
        _dockRefresh.Interval = TimeSpan.FromSeconds(4);
        _dockRefresh.Tick += (_, _) => RefreshDock();
        _systemSample = DispatcherQueue.CreateTimer();
        _systemSample.Interval = TimeSpan.FromSeconds(2);
        _systemSample.Tick += (_, _) => SampleSystem();
        _window.Closed += (_, _) =>
        {
            _dockRefresh.Stop();
            _systemSample.Stop();
        };
        foreach (var button in new[] { DockStart, CompactProjectsButton, DockExplorer, DockSwitcher, DockLibrary })
            WireDockButton(button);
        _cpuRing = new RingGauge(64, 6, 14, warnAt: .9);
        _memoryRing = new RingGauge(64, 6, 14, warnAt: .9);
        _diskRing = new RingGauge(64, 6, 14, warnAt: .9);
        _dayRing = new RingGauge(50, 5, 12);
        CpuRingHost.Child = _cpuRing;
        MemoryRingHost.Child = _memoryRing;
        DiskRingHost.Child = _diskRing;
        DayRingHost.Child = _dayRing;
        foreach (var card in new FrameworkElement[] { DesktopNightCard, DesktopMediaCard, DesktopSystemCard, DesktopCalendarCard, DesktopRecentCard })
            LiftOnHover(card);
        // The dock rises out of the bottom edge and grows from its base.
        Dock.SizeChanged += (_, args) => Dock.CenterPoint = new Vector3((float)args.NewSize.Width / 2, (float)args.NewSize.Height, 0);
        ApplyDesktopWidgets();
    }

    /// <summary>
    /// Shows the desktop or the console home for the Home screen. The desktop fills the space between the bar and the
    /// dock, so the page stops scrolling vertically while it shows; its icons scroll sideways when they run over.
    /// </summary>
    private void ApplyHomeSurface()
    {
        bool home = _screen == Screen.Home;
        DesktopArea.Visibility = Visible(home && DesktopHome);
        HomePane.Visibility = Visible(home && !DesktopHome);
        // Home is a console screen sized to fit; a scrollbar there is noise. Focus and the wheel still scroll it.
        ContentScroll.VerticalScrollBarVisibility = !home ? ScrollBarVisibility.Auto
            : DesktopHome ? ScrollBarVisibility.Disabled : ScrollBarVisibility.Hidden;
        PlaceProjectsPanel();
        UpdateClockVisibility();
        UpdateDock();
        FitShellFooter();
    }

    /// <summary>
    /// Projects is the first desktop widget, or a dock flyout when the widget column runs out of room.
    /// </summary>
    private void PlaceProjectsPanel()
    {
        bool compact = UseCompactProjects;
        bool showButton = compact && DesktopShowing;
        if (!showButton && CompactProjectsFlyout.IsOpen)
            CompactProjectsFlyout.Hide();
        CompactProjectsButton.Visibility = Visible(showButton);

        Panel host = compact ? CompactProjectsHost : _shellHome ? DesktopWidgets : WorkspacesRow;
        if (!host.Children.Contains(ProjectsPanel))
        {
            // Check membership because Parent can be unavailable before the tree loads.
            DesktopWidgets.Children.Remove(ProjectsPanel);
            CompactProjectsHost.Children.Remove(ProjectsPanel);
            WorkspacesRow.Children.Remove(ProjectsPanel);
            host.Children.Insert(0, ProjectsPanel);
        }
        ProjectsPanel.MaxWidth = _shellHome ? double.PositiveInfinity : 760;
        ProjectsPanel.HorizontalAlignment = _shellHome ? HorizontalAlignment.Stretch : HorizontalAlignment.Left;
        ProjectsPanel.Margin = _shellHome ? new Thickness(0) : new Thickness(0, 10, 0, 10);
        ProjectsPanel.Padding = _shellHome ? new Thickness(18, 14, 18, 16) : new Thickness(22, 16, 22, 20);
        ProjectsPanel.CornerRadius = new CornerRadius(20);
        // On the desktop Projects is one of the widgets, so it wears their glass and their header.
        ProjectsPanel.Background = ThemeBrush(_shellHome ? "HeliosWidgetFill" : "HeliosShellPanel");
        ProjectsPanel.BorderBrush = ThemeBrush(_shellHome ? "HeliosWidgetEdge" : "HeliosShellEdge");
        ProjectsGlyph.Visibility = Visible(_shellHome);
        ProjectsLabel.FontSize = _shellHome ? 11 : 13;
        ProjectsLabel.CharacterSpacing = _shellHome ? 140 : 160;
        ProjectsLabel.Foreground = ThemeBrush(_shellHome ? "HeliosMuted" : "HeliosAccentText");
        PinProjectButton.MinHeight = _shellHome ? 30 : 36;
        PinProjectButton.Padding = _shellHome ? new Thickness(12, 0, 12, 0) : new Thickness(14, 6, 14, 6);
        PinProjectButton.FontSize = _shellHome ? 12 : 14;
        PinProjectButton.Margin = _shellHome ? new Thickness(0, -4, -6, -4) : new Thickness(0);
        ProjectEmpty.FontSize = _shellHome ? 13 : 15;
        ProjectName.FontSize = _shellHome ? 22 : 30;
        ProjectCodingText.MaxWidth = compact ? 144 : _shellHome ? 96 : double.PositiveInfinity;
        // The secondary actions keep their icons and tooltips, and the coding app keeps its name.
        foreach (var label in new[] { ProjectTerminalLabel, ProjectToolsLabel, ProjectFolderLabel })
            label.Visibility = Visible(!_shellHome);
    }

    /// <summary>The wallpaper clock replaces the small one in the status island while the desktop shows.</summary>
    private void UpdateClockVisibility()
    {
        WallClock.Visibility = Visible(_theme.ShowClock);
        // The center clock bar style moves the time out of the status island into its own.
        bool centerClock = _preferences.Bar == BarStyle.Kairos && _theme.ShowClock && _size.Width >= 760;
        BarClockIsland.Visibility = Visible(centerClock);
        Clock.Visibility = Visible(_theme.ShowClock && !centerClock && _size.Width >= (_shellHome ? 940 : 700) && !DesktopShowing);
    }

    private void SizeDesktop()
    {
        bool narrow = NarrowDesktop;
        DesktopWidgetColumn.Width = new GridLength(narrow ? 0 : _size.Width >= 1700 ? 420 : 380);
        DesktopWidgetScroll.Visibility = Visible(!narrow);
        DesktopArea.ColumnSpacing = narrow ? 0 : 32;
        CompactProjectsScroll.Width = Math.Clamp(_size.Width - 48, 0, 480);
        CompactProjectsScroll.MaxHeight = Math.Clamp(_size.Height - 120, 0, 520);
        PlaceProjectsPanel();
        ControlCard.Width = Math.Max(0, Math.Min(430, _size.Width - 32)); // Its 16 px margins stay on screen.
        // Short screens (handhelds) keep the icons: the clock steps down a size.
        bool compact = _size.Height < 760;
        DesktopTime.FontSize = _preferences.Clock == ClockFace.Minimal ? (compact ? 52 : 64) : compact ? 76 : 112;
        DesktopTime.LineHeight = DesktopTime.FontSize * 1.05;
        StackedDay.FontSize = compact ? 120 : 168;
        StackedDay.LineHeight = StackedDay.FontSize * .95;
        UpdateSystemSampling();
    }

    // ---- Widgets ----

    /// <summary>Applies Settings > Desktop: the clock face and which widgets show.</summary>
    private void ApplyDesktopWidgets()
    {
        var face = _preferences.Clock;
        ClockGrand.Visibility = Visible(face != ClockFace.Stacked);
        ClockStacked.Visibility = Visible(face == ClockFace.Stacked);
        DesktopTime.FontWeight = face == ClockFace.Minimal ? Microsoft.UI.Text.FontWeights.Normal : Microsoft.UI.Text.FontWeights.SemiBold;
        DesktopTime.Opacity = face == ClockFace.Minimal ? .9 : 1;
        DesktopGreeting.Visibility = Visible(face != ClockFace.Minimal);
        DesktopMeridiem.FontSize = face == ClockFace.Minimal ? 18 : 26;
        DesktopMeridiem.Margin = new Thickness(0, 0, 0, face == ClockFace.Minimal ? 12 : 22);
        SizeDesktop();
        DesktopSystemCard.Visibility = Visible(_preferences.WidgetSystem);
        DesktopCalendarCard.Visibility = Visible(_preferences.WidgetCalendar);
        _calendarDay = default; // Rebuild the month with the current brushes.
        RenderDesktopMedia(_media?.Current);
        RenderClockNow();
        if (_ready)
            ShowDesktop();
    }

    private void RenderClockNow() => RenderDesktopClock(DateTime.Now);

    private bool ShouldSampleSystem => DesktopShowing && _preferences.WidgetSystem
        && DesktopWidgetScroll.Visibility == Visibility.Visible && _windowActive && !_suspended && !_closed;

    /// <summary>The system monitor samples only while it is on screen and Helios is in front.</summary>
    private void UpdateSystemSampling()
    {
        if (_systemSample is not { } timer || ShouldSampleSystem == timer.IsRunning)
            return;
        if (ShouldSampleSystem)
        {
            SampleSystem();
            timer.Start();
        }
        else
        {
            timer.Stop();
        }
    }

    private bool _sampling;

    /// <summary>Reads off the UI thread (adapter statistics can take milliseconds), then draws.</summary>
    private async void SampleSystem()
    {
        if (!ShouldSampleSystem || _sampling)
            return;
        _sampling = true;
        SystemReading reading;
        try
        {
            reading = await Task.Run(_systemReadings.Sample);
        }
        catch (Exception error) when (error is not OutOfMemoryException)
        {
            return; // A transient counter failure must not take the shell down; the next tick retries.
        }
        finally
        {
            _sampling = false;
        }
        if (!ShouldSampleSystem)
            return;
        _cpuHistory.Add(reading.CpuPercent);
        _netHistory.Add(reading.DownloadPerSecond + reading.UploadPerSecond);
        NetDownText.Text = "↓ " + ShellWidgets.RateLabel(reading.DownloadPerSecond);
        NetUpText.Text = "↑ " + ShellWidgets.RateLabel(reading.UploadPerSecond);
        double memory = reading.MemoryTotal == 0 ? 0 : (double)reading.MemoryUsed / reading.MemoryTotal;
        double disk = reading.DiskTotal == 0 ? 0 : (double)reading.DiskUsed / reading.DiskTotal;
        _cpuRing.Set(reading.CpuPercent / 100, $"{reading.CpuPercent:0}%");
        _memoryRing.Set(memory, $"{memory * 100:0}%");
        _diskRing.Set(disk, $"{disk * 100:0}%");
        string memoryDetail = $"{ShellWidgets.Bytes(reading.MemoryUsed)} / {ShellWidgets.Bytes(reading.MemoryTotal)}";
        string diskFree = $"{ShellWidgets.Bytes(reading.DiskTotal - reading.DiskUsed)} free";
        MemoryText.Text = "Memory";
        DiskText.Text = "Disk";
        ToolTipService.SetToolTip(MemoryRingHost, $"Memory: {memoryDetail}");
        ToolTipService.SetToolTip(DiskRingHost, $"Disk: {diskFree}");
        SystemUptime.Text = $"Up {ShellWidgets.Uptime(reading.Uptime)}";
        DrawSpark(NetSpark, NetLine, NetFill, _netHistory, ceiling: null);
        AutomationPropertiesHelper.SetName(DesktopSystemCard,
            $"System: CPU {reading.CpuPercent:0} percent, memory {memoryDetail}, disk {diskFree}");
    }

    private static void DrawSpark(FrameworkElement host, Microsoft.UI.Xaml.Shapes.Polyline line,
        Microsoft.UI.Xaml.Shapes.Polygon fill, StatsHistory history, double? ceiling)
    {
        double width = host.ActualWidth, height = host.ActualHeight;
        if (width <= 0 || height <= 0)
            return;
        var points = history.Points(width, height - 2, ceiling);
        var stroke = new Microsoft.UI.Xaml.Media.PointCollection();
        var area = new Microsoft.UI.Xaml.Media.PointCollection();
        foreach (var (x, y) in points)
        {
            stroke.Add(new global::Windows.Foundation.Point(x, y + 1));
            area.Add(new global::Windows.Foundation.Point(x, y + 1));
        }
        if (points.Count > 0)
        {
            area.Add(new global::Windows.Foundation.Point(points[^1].X, height));
            area.Add(new global::Windows.Foundation.Point(points[0].X, height));
        }
        line.Points = stroke;
        fill.Points = area;
    }

    private void DesktopCalendarFocused(object sender, RoutedEventArgs args) =>
        DesktopCalendarCard.StartBringIntoView(new BringIntoViewOptions { AnimationDesired = AnimationsEnabled });

    /// <summary>The month grid, rebuilt when the day or contrast theme changes.</summary>
    private void RenderCalendar(DateTime now, bool rebuild = false)
    {
        var today = DateOnly.FromDateTime(now);
        double left = 1 - ShellWidgets.DayProgress(now);
        _dayRing.Set(left, $"{left * 24:0.#}h");
        if (!rebuild && today == _calendarDay)
            return;
        _calendarDay = today;
        var culture = System.Globalization.CultureInfo.CurrentCulture;
        var firstDay = culture.DateTimeFormat.FirstDayOfWeek;
        CalendarDay.Text = now.Day.ToString(culture);
        string weekday = now.ToString("dddd", culture);
        CalendarWeekday.Text = weekday.Length > 0 ? char.ToUpper(weekday[0], culture) + weekday[1..] : weekday;
        CalendarTitle.Text = now.ToString("MMMM yyyy", culture);
        int week = culture.Calendar.GetWeekOfYear(now, culture.DateTimeFormat.CalendarWeekRule, firstDay);
        CalendarWeek.Text = $"Week {week}";
        CalendarGrid.Children.Clear();
        CalendarGrid.ColumnDefinitions.Clear();
        CalendarGrid.RowDefinitions.Clear();
        for (int column = 0; column < 7; column++)
            CalendarGrid.ColumnDefinitions.Add(new ColumnDefinition());
        for (int row = 0; row < 7; row++)
            CalendarGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(row == 0 ? 22 : 30) });
        var contrast = _highContrast
            && Application.Current.Resources.ThemeDictionaries.TryGetValue("HighContrast", out var dictionary)
            ? dictionary as ResourceDictionary : null;
        Brush CalendarBrush(string key) => contrast is null ? ThemeBrush(key) : AppResources.Get<Brush>(contrast, key);
        var headings = ShellWidgets.WeekdayHeadings(firstDay, culture);
        for (int column = 0; column < 7; column++)
            CalendarGrid.Children.Add(Cell(new TextBlock
            {
                Text = headings[column], FontSize = 11, Foreground = CalendarBrush("HeliosMuted"),
                HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center,
            }, 0, column));
        var days = ShellWidgets.Month(today, firstDay);
        for (int index = 0; index < days.Count; index++)
        {
            var day = days[index];
            var label = new TextBlock
            {
                Text = day.Date.Day.ToString(culture),
                FontSize = 13,
                FontWeight = day.IsToday ? Microsoft.UI.Text.FontWeights.Bold : Microsoft.UI.Text.FontWeights.Normal,
                Foreground = day.IsToday ? CalendarBrush("HeliosOnAccent") : day.InMonth ? CalendarBrush("HeliosTextPrimary") : CalendarBrush("HeliosMuted"),
                Opacity = day.InMonth ? 1 : .45,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            };
            UIElement cell = day.IsToday
                ? new Border { Width = 28, Height = 28, CornerRadius = new CornerRadius(14), Background = CalendarBrush("HeliosAccent"), Child = label }
                : label;
            CalendarGrid.Children.Add(Cell(cell, 1 + index / 7, index % 7));
        }
        AutomationPropertiesHelper.SetName(DesktopCalendarFocus, $"Calendar, {now.ToString("D", culture)}");

        static UIElement Cell(UIElement element, int row, int column)
        {
            Grid.SetRow((FrameworkElement)element, row);
            Grid.SetColumn((FrameworkElement)element, column);
            return element;
        }
    }

    // ---- Wallpaper-matched accent ----

    /// <summary>
    /// With Settings > Desktop > Match the wallpaper, the accent (and with it the bar, dock, focus and highlights) takes
    /// the wallpaper's dominant color; otherwise the theme's own accent comes back.
    /// </summary>
    private void ApplyWallpaperAccent()
    {
        if (!_preferences.MatchWallpaper)
        {
            _wallpaperAccentPath = null;
            _wallpaperAccentRequest++;
            ApplyAccentColor(_theme.Accent);
            return;
        }
        _ = MatchWallpaperAccentAsync(_backdropPath is { Length: > 0 } path && path != "\0" ? path : null);
    }

    private async Task MatchWallpaperAccentAsync(string? path)
    {
        if (path == _wallpaperAccentPath && path is not null)
            return;
        _wallpaperAccentPath = path;
        int request = ++_wallpaperAccentRequest;
        var colors = path is null ? [] : await ArtworkColors.PaletteAsync(path);
        if (request != _wallpaperAccentRequest || !_preferences.MatchWallpaper)
            return;
        ApplyAccentColor(colors.Count > 0 ? ShellWidgets.AccentFrom(colors[0]) : _theme.Accent);
        _calendarDay = default; // Today's pill takes the new accent.
        RenderClockNow();
    }

    // ---- Icons and widgets ----

    /// <summary>Re-renders the icons and the Jump back in widget for the selected workspace.</summary>
    private void ShowDesktop()
    {
        var workspace = ActiveWorkspace;
        var items = DesktopLayout.Items(_games, workspace);
        if (DesktopIcons.ItemsSource is not DesktopIcon[] shown || !shown.Select(icon => icon.Item).SequenceEqual(items))
            DesktopIcons.ItemsSource = items.Select(item => new DesktopIcon(item)).ToArray();
        DesktopEmpty.Visibility = Visible(items.Count == 0);
        DesktopEmptyTitle.Text = workspace is null ? "No apps yet" : $"{workspace.Name} is empty";
        DesktopEmptyText.Text = workspace is null
            ? "Refresh the library in Games, or add an app with Add file or Installed app."
            : "Right-click the desktop to add a folder or website, or right-click an app in Games → Apps to add it here.";
        DesktopWorkspaceLine.Text = workspace is null
            ? $"{CountLabel(items.Count, "app")} on this desktop"
            : $"{workspace.Name} · {CountLabel(items.Count, "item")}";

        IReadOnlyList<GameEntry> recent = _preferences.WidgetGames ? DesktopLayout.RecentGames(_games, 4) : [];
        if (DesktopRecent.ItemsSource is not Tile[] tiles || !tiles.Select(tile => tile.Game).SequenceEqual(recent))
            DesktopRecent.ItemsSource = recent.Select(game => new Tile(game, RecentTileStyle)).ToArray();
        DesktopRecentCard.Visibility = Visible(recent.Count > 0);
        DesktopRecentTitle.Text = recent.Any(game => game.LastLaunch is not null) ? "JUMP BACK IN" : "YOUR GAMES";

        static string CountLabel(int count, string noun) => count == 1 ? $"1 {noun}" : $"{count} {noun}s";
    }

    private bool FocusDesktopIcon(string gameId)
    {
        if (DesktopIcons.ItemsSource is not DesktopIcon[] icons)
            return false;
        int index = Array.FindIndex(icons, icon => icon.App?.Id == gameId);
        return index >= 0 && DesktopIconButton(DesktopIcons.GetOrCreateElement(index)) is { } control && control.Focus(FocusState.Programmatic);
    }

    /// <summary>The icon's button inside its layout slot (see DesktopIconTemplate).</summary>
    private static Control? DesktopIconButton(UIElement? slot) => slot switch
    {
        Panel { Children: [Control button] } => button,
        Control button => button,
        _ => null,
    };

    private void RenderDesktopClock(DateTime now)
    {
        var culture = System.Globalization.CultureInfo.CurrentCulture;
        bool twentyFour = _preferences.Clock24Hour;
        // The meridiem sits beside the big digits instead of inside them, like a watch face.
        DesktopTime.Text = now.ToString(twentyFour ? "HH:mm" : "h:mm", culture);
        DesktopMeridiem.Text = twentyFour ? string.Empty : now.ToString("tt", culture);
        StackedDay.Text = now.Day.ToString("00", culture);
        StackedMonth.Text = now.ToString("MMMM", culture).ToUpper(culture);
        StackedTime.Text = $"{now.ToString("dddd", culture)} · {now.ToString(twentyFour ? "HH:mm" : "t", culture)}";
        DesktopDate.Text = _preferences.Clock == ClockFace.Stacked ? string.Empty : $"{now.ToString("dddd", culture)}, {now.ToString("M", culture)}";
        DesktopDate.Visibility = Visible(_preferences.Clock != ClockFace.Stacked);
        DesktopGreeting.Text = DesktopLayout.Greeting(now.Hour).ToUpperInvariant();
        ControlTime.Text = now.ToString(twentyFour ? "HH:mm" : "t", culture);
        ControlDate.Text = now.ToString("D", culture);
        if (_preferences.WidgetCalendar)
            RenderCalendar(now);
        RenderNightCard(now);
    }

    // ---- Night card ----

    private bool? _modernStandby;

    /// <summary>From 21:00 to 05:00: how much of a night's sleep is left, and Sleep (or display off) and Lock.</summary>
    private void RenderNightCard(DateTime now)
    {
        bool show = _preferences.WidgetNight && ShellWidgets.IsNight(now);
        DesktopNightCard.Visibility = Visible(show);
        if (!show)
            return;
        var culture = System.Globalization.CultureInfo.CurrentCulture;
        string wake = now.Date.AddHours(ShellWidgets.WakeHour).ToString(_preferences.Clock24Hour ? "HH:mm" : "t", culture);
        // The wake time sits in the header, so the body only says how much sleep is left.
        string rest = $"Sleep now and you still get {ShellWidgets.Duration(ShellWidgets.UntilWake(now))}.";
        NightHeadline.Text = ShellWidgets.NightHeadline(now);
        NightWake.Text = $"Wake {wake}";
        // The timeline: what is behind the dot is the night so far; the bright trail ahead is the sleep that is left.
        double through = ShellWidgets.NightProgress(now);
        NightPassed.Width = new GridLength(Math.Max(through, .0001), GridUnitType.Star);
        NightLeft.Width = new GridLength(Math.Max(1 - through, .0001), GridUnitType.Star);
        NightStart.Text = now.Date.AddHours(ShellWidgets.NightStartHour).ToString(_preferences.Clock24Hour ? "HH:mm" : "t", culture);
        NightEnd.Text = wake;
        NightDetail.Text = _keepAwake ? rest + " Keep awake is on, so this PC will not sleep by itself." : rest;
        // Modern Standby PCs sleep by turning the display off, as the power menu does.
        bool standby = _modernStandby ??= Power.IsModernStandby();
        NightSleepText.Text = standby ? "Display off" : "Sleep";
        AutomationPropertiesHelper.SetName(NightSleep, standby ? "Turn off the display" : "Sleep");
    }

    private void NightSleepClicked(object sender, RoutedEventArgs args)
    {
        PlayMenuSound(MenuCue.Confirm);
        if (_modernStandby ??= Power.IsModernStandby())
            RunPower(PowerAction.TurnOffDisplay, "Requesting display off…");
        else
            RunPower(PowerAction.Sleep, "Requesting sleep…");
    }

    /// <summary>A card rises a few pixels under the pointer, like lifting a card off the desk.</summary>
    private static void LiftOnHover(FrameworkElement card)
    {
        ShellTransitions.SmoothProperties(card, ShellTransitions.Smooth.Translation, 200);
        card.PointerEntered += (_, _) => card.Translation = new Vector3(0, -3, 0);
        card.PointerExited += (_, _) => card.Translation = Vector3.Zero;
        card.PointerCanceled += (_, _) => card.Translation = Vector3.Zero;
    }

    private void SystemTaskManagerClicked(object sender, RoutedEventArgs args) =>
        OpenSystemSurface(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), "Taskmgr.exe"), "Task Manager");

    private void NightLockClicked(object sender, RoutedEventArgs args)
    {
        PlayMenuSound(MenuCue.Confirm);
        if (!SessionControls.Lock())
            Status.Text = "Windows did not lock the PC.";
    }

    private void RenderDesktopMedia(MediaSnapshot? media)
    {
        RenderControlMedia(media);
        DesktopMediaCard.Visibility = Visible(media is not null && _preferences.WidgetMedia);
        if (media is null)
            return;
        DesktopMediaProgress.Visibility = Visible(media.Progress is not null);
        DesktopMediaProgress.Value = media.Progress ?? 0;
        DesktopMediaSource.Text = MediaSessions.DisplayName(media.SourceApp).ToUpperInvariant();
        DesktopMediaTitle.Text = media.Title;
        DesktopMediaArtist.Text = media.Artist;
        DesktopMediaPlayGlyph.Glyph = media.IsPlaying ? "" : "";
        DesktopMediaPlayPause.IsEnabled = media.CanPlayPause;
        DesktopMediaNext.IsEnabled = media.CanNext;
        DesktopMediaPrevious.IsEnabled = media.CanPrevious;
    }

    private async void DesktopIconClicked(object sender, RoutedEventArgs args)
    {
        if (sender is not FrameworkElement { DataContext: DesktopIcon icon } source)
            return;
        if (icon.App is { } app)
        {
            if (!app.IsAvailable)
            {
                OpenDetails(app);
                return;
            }
            await LaunchAsync(app, source);
        }
        else if (icon.Item.Item is { } item)
        {
            PlayMenuSound(MenuCue.Confirm);
            if (AnimationsEnabled)
            {
                source.CenterPoint = new Vector3((float)source.ActualWidth / 2, (float)source.ActualHeight / 2, 0);
                Motion.Pop(source, 1.1f);
            }
            await RunWorkspaceItemAsync(item);
        }
    }

    private void DesktopIconContextRequested(UIElement sender, ContextRequestedEventArgs args)
    {
        if (sender is not Button { DataContext: DesktopIcon icon } button || PowerMenuOpen || IntroShowing)
            return;
        args.Handled = true;
        var menu = icon.App is { } app ? GameMenu(app, button) : new MenuFlyout();
        if (icon.App is null && icon.Item.Item is { } item)
        {
            var open = new MenuFlyoutItem { Text = "Open" };
            open.Click += async (_, _) => await RunWorkspaceItemAsync(item);
            menu.Items.Add(open);
        }
        if (ActiveWorkspace is { } workspace && WorkspaceEntry(workspace, icon) is { } entry)
        {
            menu.Items.Add(new MenuFlyoutSeparator());
            var launch = new ToggleMenuFlyoutItem { Text = $"Start when {workspace.Name} opens", IsChecked = entry.LaunchOnOpen };
            launch.Click += (_, _) => UpdateWorkspace(workspace.Id, current => current with
            {
                Items = current.Items.Select(each => each == entry ? each with { LaunchOnOpen = !each.LaunchOnOpen } : each).ToArray(),
            });
            menu.Items.Add(launch);
            var remove = new MenuFlyoutItem { Text = $"Remove from {workspace.Name}" };
            remove.Click += (_, _) => UpdateWorkspace(workspace.Id, current => current with
            {
                Items = current.Items.Where(each => each != entry).ToArray(),
            });
            menu.Items.Add(remove);
        }
        ShowMenu(menu, button, args);
    }

    /// <summary>The workspace item an icon came from: the item itself, or the app entry that put an app on the desktop.</summary>
    private static WorkspaceItem? WorkspaceEntry(Workspace workspace, DesktopIcon icon) => icon.Item.Item is { } item
        ? workspace.Items.FirstOrDefault(each => each == item)
        : icon.App is { } app ? workspace.Items.FirstOrDefault(each => each.Kind == WorkspaceItemKind.App && each.Target == app.Id) : null;

    /// <summary>Right-clicking the empty desktop: add to it, start a workspace, or change the wallpaper.</summary>
    private void DesktopContextRequested(UIElement sender, ContextRequestedEventArgs args)
    {
        if (args.OriginalSource is DependencyObject source && FindParent<Button>(source) is not null)
            return; // An icon's own menu handles it.
        if (PowerMenuOpen || IntroShowing)
            return;
        args.Handled = true;
        var menu = new MenuFlyout();
        void Add(string text, string glyph, Action action)
        {
            var item = new MenuFlyoutItem { Text = text, Icon = new FontIcon { Glyph = glyph } };
            item.Click += (_, _) => action();
            menu.Items.Add(item);
        }
        Add("Search everything", "", OpenPalette);
        if (ActiveWorkspace is { } workspace)
        {
            menu.Items.Add(new MenuFlyoutSeparator());
            Add($"Add a folder to {workspace.Name}…", "", () => _ = AddFolderAsync(workspace.Id));
            Add($"Add a website to {workspace.Name}…", "", () => AddWebsite(DesktopSurface, workspace.Id));
            Add($"Open {workspace.Name}", "", () => _ = OpenWorkspaceAsync(workspace.Id));
        }
        else
        {
            Add("Add an app…", "", () => ManageAppsClicked(this, new RoutedEventArgs()));
        }
        Add("New workspace", "", () => _ = NewWorkspaceAsync());
        menu.Items.Add(new MenuFlyoutSeparator());
        Add("Change the wallpaper…", "", () => OpenSettingsPage(SettingsPage.Appearance));
        Add("Tile open windows again", "", () => RetileClicked(this, new RoutedEventArgs()));
        ShowMenu(menu, DesktopSurface, args);
    }

    private void ShowMenu(MenuFlyout menu, FrameworkElement anchor, ContextRequestedEventArgs args)
    {
        if (args.TryGetPosition(anchor, out var point))
            menu.ShowAt(anchor, point);
        else
            menu.ShowAt(anchor);
        PlayMenuSound(MenuCue.Open);
    }

    private static T? FindParent<T>(DependencyObject? element) where T : DependencyObject
    {
        while (element is not null)
        {
            if (element is T match)
                return match;
            element = Microsoft.UI.Xaml.Media.VisualTreeHelper.GetParent(element);
        }
        return null;
    }

    // ---- Dock ----

    /// <summary>Shows the dock with the desktop and keeps its running apps current only while it is on screen.</summary>
    private void UpdateDock()
    {
        bool show = DesktopShowing && _ready;
        Dock.Visibility = Visible(show);
        if (!show && (_dockPointer ?? _dockFocus) is not null)
        {
            _dockPointer = _dockFocus = null;
            MagnifyDock();
        }
        if (show && _windowActive && !_suspended)
        {
            RefreshDock();
            _dockRefresh?.Start();
        }
        else
        {
            _dockRefresh?.Stop();
        }
        UpdateSystemSampling();
    }

    /// <summary>Lists the apps with open windows, one icon each, without rebuilding when nothing changed.</summary>
    private bool _dockReading;

    private async void RefreshDock()
    {
        if (!DesktopShowing || !_windowActive || _closed)
        {
            _dockRefresh?.Stop();
            return;
        }
        if (_dockReading)
            return;
        var exclude = new HashSet<nint> { WindowNative.GetWindowHandle(_window) };
        if (_switcher is not null)
            exclude.Add(_switcher.Handle);
        if (_overlay is not null)
            exclude.Add(WindowNative.GetWindowHandle(_overlay));
        List<TaskWindow> windows;
        _dockReading = true;
        try
        {
            // Each window costs a process open and an AUMID query; keep that off the UI thread.
            windows = await Task.Run(() => TaskWindows.List(exclude, limit: 64));
        }
        catch (Exception error) when (error is System.ComponentModel.Win32Exception or InvalidOperationException)
        {
            return;
        }
        finally
        {
            _dockReading = false;
        }
        if (!DesktopShowing || !_windowActive || _closed)
            return;
        var groups = DesktopLayout.GroupWindows(windows, window => window.ProcessPath ?? window.IconSource ?? $"\0window:{window.Handle}");
        var signature = groups.SelectMany(group => group.Windows.Select(window => (group.Key, window))).ToArray();
        if (_dockSignature is not null && _dockSignature.SequenceEqual(signature))
            return;
        _dockSignature = signature;
        int generation = ++_dockGeneration;
        var focused = FocusManager.GetFocusedElement(XamlRoot) is Button { Tag: DockGroup<TaskWindow> current } ? current.Key : null;
        // Keyed by app, so the dock's theme transitions see real arrivals and departures: an app that opens fades in
        // and its neighbors slide aside, one that closes fades out and the gap closes, and the rest stay put.
        var next = new List<Button>(groups.Count);
        foreach (var group in groups)
        {
            string handles = string.Join(',', group.Windows.Select(window => window.Handle));
            var existing = DockApps.Children.OfType<Button>().FirstOrDefault(button => button.Tag is DockGroup<TaskWindow> shown && shown.Key == group.Key);
            if (existing is { Tag: DockGroup<TaskWindow> same } && string.Join(',', same.Windows.Select(window => window.Handle)) == handles)
            {
                // Same windows, but a title or minimized state may have changed: refresh the labels and the menu's data.
                existing.Tag = group;
                UpdateDockButton(existing, group);
                next.Add(existing);
                continue;
            }
            if (existing is not null)
            {
                // Same app, different windows: keep the button (and its place) and only grow or shrink the dot.
                existing.Tag = group;
                UpdateDockButton(existing, group);
                next.Add(existing);
                continue;
            }
            next.Add(DockAppButton(group, generation));
        }
        for (int index = DockApps.Children.Count - 1; index >= 0; index--)
            if (!next.Contains(DockApps.Children[index]))
                DockApps.Children.RemoveAt(index);
        for (int index = 0; index < next.Count; index++)
        {
            int at = DockApps.Children.IndexOf(next[index]);
            if (at == index)
                continue;
            if (at >= 0)
                DockApps.Children.RemoveAt(at);
            DockApps.Children.Insert(index, next[index]);
        }
        if (focused is not null && next.FirstOrDefault(button => button.Tag is DockGroup<TaskWindow> group && group.Key == focused) is { } refocus
            && FocusManager.GetFocusedElement(XamlRoot) is not Button { Tag: DockGroup<TaskWindow> })
            refocus.Focus(FocusState.Programmatic);
        DockAppsDivider.Visibility = Visible(groups.Count > 0);
        MagnifyDock(); // Re-centers the wave on the rebuilt row, dropping a hot button that closed.
    }

    /// <summary>The running-app dot: a short dash for one window, a wider one for several. Its scale animates.</summary>
    private const float DockDotWidth = 14;

    private static float DockDotScale(int windows) => windows > 1 ? 1 : 6 / DockDotWidth;

    private void UpdateDockButton(Button button, DockGroup<TaskWindow> group)
    {
        if (button.Content is Grid { Children: [_, _, Border dot] })
            dot.Scale = new Vector3(DockDotScale(group.Windows.Count), 1, 1);
        string title = group.Front.Title;
        AutomationPropertiesHelper.SetName(button, $"{(group.Windows.Count > 1 ? $"{title} and {group.Windows.Count - 1} more" : title)}, open window");
        ToolTipService.SetToolTip(button, group.Windows.Count > 1 ? string.Join('\n', group.Windows.Select(w => w.Title)) : title);
    }

    private Button DockAppButton(DockGroup<TaskWindow> group, int generation)
    {
        var icon = new Image { Width = DesktopIconSize - 18, Height = DesktopIconSize - 18 };
        var glyph = new FontIcon { Glyph = "", FontSize = 18 };
        var dot = new Border
        {
            Width = DockDotWidth, Height = 4, CornerRadius = new CornerRadius(2),
            Background = ThemeBrush("HeliosAccent"),
            HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Bottom,
            Margin = new Thickness(0, 0, 0, -6),
            CenterPoint = new Vector3(DockDotWidth / 2, 2, 0),
            Scale = new Vector3(DockDotScale(group.Windows.Count), 1, 1),
        };
        // ImplicitTransition: a second window opening widens the dot instead of swapping it.
        ShellTransitions.SmoothProperties(dot, ShellTransitions.Smooth.Scale, 260);
        var content = new Grid { Width = DesktopIconSize - 18, Height = DesktopIconSize - 18 };
        content.Children.Add(glyph);
        content.Children.Add(icon);
        content.Children.Add(dot);
        string title = group.Front.Title;
        string name = group.Windows.Count > 1 ? $"{title} and {group.Windows.Count - 1} more" : title;
        var button = new Button
        {
            Content = content,
            Style = AppResources.Get<Style>("HeliosDockButton"),
            Padding = new Thickness(0),
            Tag = group,
        };
        AutomationPropertiesHelper.SetName(button, $"{name}, open window");
        ToolTipService.SetToolTip(button, group.Windows.Count > 1 ? string.Join('\n', group.Windows.Select(w => w.Title)) : title);
        WireDockButton(button);
        button.Click += (_, _) =>
        {
            // The icon hops while its window comes forward; the running dot stays on the shelf.
            Motion.Hop(icon, 10);
            Motion.Hop(glyph, 10);
            ActivateDockWindow(((DockGroup<TaskWindow>)button.Tag).Front);
        };
        button.ContextRequested += (sender, args) =>
        {
            args.Handled = true;
            var menu = new MenuFlyout();
            var current = (DockGroup<TaskWindow>)button.Tag;
            foreach (var window in current.Windows)
            {
                var item = new MenuFlyoutItem { Text = window.Title, Icon = new FontIcon { Glyph = window.Minimized ? "" : "" } };
                item.Click += (_, _) => ActivateDockWindow(window);
                menu.Items.Add(item);
            }
            menu.Items.Add(new MenuFlyoutSeparator());
            var close = new MenuFlyoutItem { Text = current.Windows.Count > 1 ? "Close all windows" : "Close window" };
            close.Click += (_, _) =>
            {
                foreach (var window in current.Windows)
                    TaskWindows.Close(window.Handle);
                DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () => { _dockSignature = null; RefreshDock(); });
            };
            menu.Items.Add(close);
            ShowMenu(menu, button, args);
        };
        _ = LoadDockIconAsync(icon, glyph, group.Front.IconSource, generation);
        return button;
    }

    private async Task LoadDockIconAsync(Image target, FontIcon fallback, string? source, int generation)
    {
        int size = (int)Math.Ceiling((DesktopIconSize - 18) * Math.Max(1, XamlRoot?.RasterizationScale ?? 1));
        var pixels = await ShellIcons.GetAsync(source, size);
        // A button whose app closed before its icon arrived is gone from the dock; it keeps the icon harmlessly.
        if (pixels is null || generation > _dockGeneration)
            return;
        var bitmap = new WriteableBitmap(pixels.Width, pixels.Height);
        using (var stream = System.Runtime.InteropServices.WindowsRuntime.WindowsRuntimeBufferExtensions.AsStream(bitmap.PixelBuffer))
            await stream.WriteAsync(pixels.Bgra);
        bitmap.Invalidate();
        target.Source = bitmap;
        fallback.Visibility = Visibility.Collapsed;
    }

    private void ActivateDockWindow(TaskWindow window)
    {
        PlayMenuSound(MenuCue.Confirm);
        if (!TaskWindows.Activate(window.Handle))
        {
            Status.Text = $"Could not bring {window.Title} forward.";
            _dockSignature = null;
            RefreshDock();
        }
    }

    private void DockStartClicked(object sender, RoutedEventArgs args) => OpenPalette();

    // ---- Dock magnification ----

    // The dock button under the pointer, and the one with keyboard or controller focus. The pointer wins.
    private Button? _dockPointer;
    private Button? _dockFocus;

    /// <summary>
    /// Hover, focus and press feedback for a dock button. The artwork inside the button moves, never the button, so
    /// its hit target and focus outline stay put and the pointer cannot slip off a lifted icon.
    /// </summary>
    private void WireDockButton(Button button)
    {
        if (button.Content is not FrameworkElement icon)
            return;
        ShellTransitions.SmoothProperties(icon, ShellTransitions.Smooth.Scale | ShellTransitions.Smooth.Translation, 170);
        icon.SizeChanged += (_, args) =>
            icon.CenterPoint = new Vector3((float)args.NewSize.Width / 2, (float)args.NewSize.Height / 2, 0);
        button.PointerEntered += (_, _) => SetDockPointer(button);
        button.PointerExited += (_, _) => ClearDockPointer(button);
        button.PointerCanceled += (_, _) => ClearDockPointer(button);
        button.PointerCaptureLost += (_, _) => MagnifyDock();
        button.GotFocus += (_, _) =>
        {
            // Keyboard and controller focus magnify like the pointer; a click's own focus is already covered by hover.
            _dockFocus = button.FocusState is FocusState.Keyboard or FocusState.Programmatic ? button : null;
            MagnifyDock();
        };
        button.LostFocus += (_, _) =>
        {
            if (_dockFocus == button)
            {
                _dockFocus = null;
                MagnifyDock();
            }
        };
        // Button marks presses handled, so listen for handled ones too: the icon sinks under the finger.
        button.AddHandler(PointerPressedEvent, new PointerEventHandler((_, _) => icon.Scale = new Vector3(.9f, .9f, 1)), handledEventsToo: true);
        button.AddHandler(PointerReleasedEvent, new PointerEventHandler((_, _) => MagnifyDock()), handledEventsToo: true);
    }

    private void SetDockPointer(Button button)
    {
        _dockPointer = button;
        MagnifyDock();
    }

    private void ClearDockPointer(Button button)
    {
        if (_dockPointer != button)
            return;
        _dockPointer = null;
        MagnifyDock();
    }

    /// <summary>The dock's buttons in the order they sit, across its fixed ends and scrolling middle.</summary>
    private IEnumerable<Button> DockButtons()
    {
        yield return DockStart;
        if (CompactProjectsButton.Visibility == Visibility.Visible)
            yield return CompactProjectsButton;
        foreach (var button in WorkspacePills.Children.OfType<Button>())
            yield return button;
        foreach (var button in DockApps.Children.OfType<Button>())
            yield return button;
        yield return DockExplorer;
        yield return DockSwitcher;
        yield return DockLibrary;
    }

    /// <summary>
    /// Magnifies the dock around the hot button: it grows and rises, its neighbours lean in a little, and the rest stay
    /// at rest. Implicit transitions animate every change, so sweeping across the dock rolls a wave along it. Without
    /// layout motion only the hot icon grows, with no lift and no neighbours.
    /// </summary>
    private void MagnifyDock()
    {
        var hot = _dockPointer ?? _dockFocus;
        bool wave = ShellTransitions.Active;
        int at = -1, index = 0;
        var buttons = DockButtons().ToList();
        if (hot is not null)
        {
            at = buttons.IndexOf(hot);
            if (at < 0)
            {
                // The hot button was rebuilt away (its app closed, the workspaces re-rendered): let it go.
                _dockPointer = _dockPointer == hot ? null : _dockPointer;
                _dockFocus = _dockFocus == hot ? null : _dockFocus;
            }
        }
        foreach (var button in buttons)
        {
            if (button.Content is FrameworkElement icon)
            {
                int distance = at < 0 ? int.MaxValue : Math.Abs(index - at);
                // A pill showing its name only swells a touch: scaled-up text reads as a glitch, not a lift.
                bool labelled = icon is StackPanel { Children: [_, TextBlock { Visibility: Visibility.Visible }] };
                (float scale, float lift) = distance switch
                {
                    0 when labelled => (1.04f, wave ? -2f : 0),
                    0 => (1.16f, wave ? -4f : 0),
                    1 when wave && !labelled => (1.06f, -1.5f),
                    _ => (1f, 0f),
                };
                icon.Scale = new Vector3(scale, scale, 1);
                icon.Translation = new Vector3(0, lift, 0);
            }
            index++;
        }
    }

    private void DockSwitcherClicked(object sender, RoutedEventArgs args)
    {
        if (!OpenSwitcher(controller: _controllerInput))
            Status.Text = "No other apps are open.";
    }

    /// <summary>The desktop settles in a short ripple. Off-screen widgets and distant icons skip the stagger.</summary>
    private void StaggerDesktop(double startMs, bool iconsOnly = false)
    {
        Motion.Stagger(Realized(DesktopIcons).Select(slot => (UIElement?)DesktopIconButton(slot) ?? slot),
            new Vector3(0, 8, 0), stepMs: 14, durationMs: 220, startMs: startMs, limit: 10, fromOpacity: .72f);
        if (iconsOnly)
            return;
        if (DesktopWidgetScroll.Visibility == Visibility.Visible)
            Motion.Stagger(VisibleWidgetsInViewport(),
                new Vector3(12, 0, 0), stepMs: 24, durationMs: 260, startMs: startMs, limit: 5, fromOpacity: .72f);
        if (Dock.Visibility == Visibility.Visible)
        {
            // The dock rises from the bottom edge just after the icons start, growing from its base.
            Motion.Enter(Dock, new Vector3(0, 22, 0), 420, delayMs: startMs + 60, fromOpacity: 0, fromScale: .94f);
            // Its contents follow in a quick left-to-right ripple.
            Motion.Stagger(DockButtons().Where(button => button.Visibility == Visibility.Visible),
                new Vector3(0, 10, 0), stepMs: 18, durationMs: 320, startMs: startMs + 120, limit: 16, fromOpacity: 0);
        }
    }

    private IEnumerable<UIElement> VisibleWidgetsInViewport()
    {
        double viewportHeight = DesktopWidgetScroll.ViewportHeight;
        foreach (var child in DesktopWidgets.Children)
        {
            if (child.Visibility != Visibility.Visible)
                continue;
            if (viewportHeight > 0 && child is FrameworkElement element && element.ActualHeight > 0)
            {
                try
                {
                    double top = element.TransformToVisual(DesktopWidgetScroll).TransformPoint(default).Y;
                    if (top >= viewportHeight || top + element.ActualHeight <= 0)
                        continue;
                }
                catch (ArgumentException)
                {
                    // Not yet connected to the visual tree; include it rather than dropping the entrance.
                }
            }
            yield return child;
        }
    }
}
