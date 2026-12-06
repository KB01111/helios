using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private bool _shellHome;
    private HomeFocus? _shellHomeView;
    private bool _requestedPlayHome;
    // Settings > Desktop > Use the Helios desktop in a window. Read before the first frame (MainWindow peeks it).
    private bool _shellInWindow;

    private HomeFocus EffectiveHome => _shellHome ? _shellHomeView ?? _preferences.Home
        : _requestedPlayHome ? HomeFocus.Play : _preferences.Home;
    private bool ShellWorkHome => _shellHome && EffectiveHome == HomeFocus.Work;
    private bool ShellPlayHome => _shellHome && EffectiveHome == HomeFocus.Play;
    private Button SelectedHomeTab => ShellPlayHome ? XboxPlayTab : HomeTab;

    private void ShowShellHome(HomeFocus view, bool fromDesktop = false)
    {
        if (!_shellHome && !fromDesktop)
            return;

        bool changingView = EffectiveHome != view;
        bool switchingHome = changingView && _screen == Screen.Home;
        if (changingView)
        {
            if (switchingHome)
            {
                PlayMenuSound(MenuCue.Switch);
                CloseTransientPanels();
            }
            _returnFocusId = null;
        }
        if (_shellHome)
            _shellHomeView = view;
        _requestedPlayHome = !_shellHome && fromDesktop;
        ApplyHomeFocus();
        ApplyWorkspaceGraphics();
        Navigate(Screen.Home, MenuCue.Switch);
        if (switchingHome)
            AnimateShellHomeSwitch();
    }

    private void RenderHomeTabs()
    {
        HomeTab.Content = _shellHome ? "Work" : "Home";
        XboxPlayTab.Visibility = Visible(_shellHome);
        bool homeTab = _screen == Screen.Home || (_screen == Screen.Details && _returnScreen == Screen.Home);
        SetTab(HomeTab, homeTab && !ShellPlayHome);
        SetTab(XboxPlayTab, homeTab && ShellPlayHome);
        AutomationPropertiesHelper.SetName(HomeTab, _shellHome && homeTab && !ShellPlayHome ? "Work, selected"
            : _shellHome ? "Work" : "Home");
        AutomationPropertiesHelper.SetName(XboxPlayTab, homeTab && ShellPlayHome ? "Play, selected" : "Play");
        SetTab(LibraryTab, !homeTab && _screen is Screen.Library or Screen.Picker or Screen.Details);
        SetTab(SettingsTab, _screen == Screen.Settings);
        RenderShellLayout();
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, MoveTabIndicator);
    }

    private void RenderShellLayout()
    {
        double width = _size.Width;
        bool xboxMode = XboxMode.IsActive() == true;
        // On Work the desktop's own dock shows; the shell dock serves Play.
        XboxDock.Visibility = Visible(_shellHome && _screen == Screen.Home && !DesktopHome);
        BrandMark.Visibility = Visible(!_shellHome || width >= 735);
        Brand.Visibility = Visible(width >= (_shellHome ? 1120 : 900));
        UpdateClockVisibility();
        XboxBadge.Visibility = Visible(xboxMode && width >= 1350);
        BarActivities.Visibility = Visible(!_shellHome || width >= 1400);
        ExitLabel.Visibility = Visible(InHeliosMode && width >= 850); // Outside Helios mode the button closes Helios.
        HeliosModeLabel.Visibility = Visible(width >= 850);
        // Inside the shell, Workspaces is a section under Projects rather than a second page title.
        WorkspaceTitle.FontSize = _shellHome ? 22 : 34;
        WorkspaceTitle.FontWeight = _shellHome ? Microsoft.UI.Text.FontWeights.SemiBold : Microsoft.UI.Text.FontWeights.Bold;
        ApplyBarStyle();
        // On short screens the selected project pill already names the project, so the title gives its row back.
        ProjectName.Visibility = Visible(_size.Height >= 820);
        // Only where the screen has room below Projects and Workspaces, so it never sits under interactive content.
        // The desktop draws its own wall clock, so this one is for a Work home without it.
        bool desktopClock = ShellWorkHome && !DesktopHome && _screen == Screen.Home && _theme.ShowClock && _size.Height >= 960 && width >= 1200;
        if (desktopClock != (DesktopClock.Visibility == Visibility.Visible))
        {
            DesktopClock.Visibility = Visible(desktopClock);
            UpdateClock();
        }
        RenderActiveWorkspaceStatus();
        FitShellFooter();
        // The Work desktop is for coding and reading: a still background, short transitions, no console sounds.
        _graphics.SetWorkDesktop(DesktopHome && _screen == Screen.Home);
    }

    /// <summary>
    /// With the dock showing, the status and input hints share its row so the footer takes one row instead of two
    /// (Xbox mode is full screen, often 1280×720 effective on handhelds). Hints stay only when they fit beside the dock.
    /// </summary>
    private void FitShellFooter()
    {
        bool dock = XboxDock.Visibility == Visibility.Visible;
        int row = dock ? 0 : 1;
        Grid.SetRow(Status, row);
        Grid.SetRow(Hints, row);
        XboxDock.Margin = new Thickness(0, 0, 0, dock ? 0 : 6);
        // The desktop's key hints are for the couch: keyboard and mouse get a clean desktop under the dock.
        Hints.Visibility = Visible(_theme.ShowHints && _size.Width >= 760
            && (!DesktopShowing || _controllerInput && _controllerEnabled && _adaptiveHints));
        QuietDesktopFooter();
        if (!dock)
        {
            Status.MaxWidth = double.PositiveInfinity;
            return;
        }

        var unbounded = new global::Windows.Foundation.Size(double.PositiveInfinity, double.PositiveInfinity);
        XboxDock.Measure(unbounded);
        double side = Math.Max(0, (_size.Width - XboxDock.DesiredSize.Width) / 2 - Footer.Padding.Left - 16);
        Status.MaxWidth = side;
        if (Hints.Visibility == Visibility.Visible)
        {
            Hints.Measure(unbounded);
            Hints.Visibility = Visible(Hints.DesiredSize.Width <= side);
        }
    }

    // The footer's everyday line (the library count, or loading). The desktop leaves it out: the dock is its bottom edge.
    private string _routineStatus = "Loading library…";
    private bool _statusWatched;

    /// <summary>
    /// On the desktop the floating dock is the bottom of the screen, so the footer keeps only what is worth reading:
    /// messages (centered under the dock), and key hints once a controller is in use. Its height stays reserved, so
    /// the dock never jumps when a message comes or goes.
    /// </summary>
    private void QuietDesktopFooter()
    {
        if (!_statusWatched)
        {
            _statusWatched = true;
            Status.RegisterPropertyChangedCallback(TextBlock.TextProperty, (_, _) => QuietDesktopFooter());
        }
        bool desktop = DesktopShowing;
        Status.Visibility = Visible(!desktop || (Status.Text.Length > 0 && Status.Text != _routineStatus));
        // Centered under the dock, unless controller hints hold the right-hand column.
        bool centered = desktop && Hints.Visibility != Visibility.Visible;
        Status.HorizontalAlignment = centered ? HorizontalAlignment.Center : HorizontalAlignment.Left;
        Status.TextAlignment = centered ? TextAlignment.Center : TextAlignment.Left;
        Grid.SetColumnSpan(Status, centered ? 2 : 1);
        // Padding plus one line of status text, so a message appearing or going never changes the height.
        Footer.MinHeight = desktop ? Footer.Padding.Top + Footer.Padding.Bottom + 22 : 0;
    }

    private void RenderActiveWorkspaceStatus()
    {
        ActiveWorkspaceStatus.Text = ShellWorkHome && _screen == Screen.Home ? ActiveWorkspace?.Name ?? string.Empty : string.Empty;
        ActiveWorkspaceStatus.Visibility = Visible(_size.Width >= 1030 && ActiveWorkspaceStatus.Text.Length > 0);
    }

    private void DockSearchClicked(object sender, RoutedEventArgs args) => OpenPalette();
    private void DockExplorerClicked(object sender, RoutedEventArgs args) => OpenFileExplorer();

    private void XboxPlayClicked(object sender, RoutedEventArgs args) => ShowShellHome(HomeFocus.Play);

    private void ApplyHomeCommand(HomeFocus view)
    {
        if (_shellHome)
            ShowShellHome(view);
        else
            ApplyPreferences(_preferences with { Home = view }, persist: true, selectHome: true);
    }
}
