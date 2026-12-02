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

    private HomeFocus EffectiveHome => _shellHome ? _shellHomeView ?? _preferences.Home : _preferences.Home;
    private bool ShellWorkHome => _shellHome && EffectiveHome == HomeFocus.Work;
    private bool ShellPlayHome => _shellHome && EffectiveHome == HomeFocus.Play;
    private Button SelectedHomeTab => ShellPlayHome ? XboxPlayTab : HomeTab;

    private void ShowShellHome(HomeFocus view)
    {
        if (!_shellHome)
            return;

        if (EffectiveHome != view)
        {
            if (_screen == Screen.Home)
                PlayMenuSound(MenuCue.Switch);
            _returnFocusId = null;
        }
        _shellHomeView = view;
        ApplyHomeFocus();
        ApplyWorkspaceGraphics();
        Navigate(Screen.Home, MenuCue.Switch);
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
        XboxDock.Visibility = Visible(_shellHome && _screen == Screen.Home);
        QuickControlsButton.Visibility = Visible(_shellHome);
        PowerButton.Visibility = Visible(!_shellHome);
        BrandMark.Visibility = Visible(!_shellHome || width >= 735);
        Brand.Visibility = Visible(width >= (_shellHome ? 1120 : 900));
        Clock.Visibility = Visible(_theme.ShowClock && width >= (_shellHome ? 940 : 700));
        XboxBadge.Visibility = Visible(xboxMode && width >= 1350);
        BarActivities.Visibility = Visible(!_shellHome || width >= 1400);
        ExitLabel.Visibility = Visible(xboxMode && width >= 850); // Outside Xbox mode the button closes Helios.
        Header.Background = _shellHome ? ThemeBrush("HeliosShellPanel") : null;
        Header.BorderBrush = _shellHome ? ThemeBrush("HeliosShellEdge") : null;
        Header.BorderThickness = new Thickness(_shellHome ? 1 : 0);
        // Inside the shell panels, Workspaces is a section under Projects rather than a second page title.
        WorkspaceTitle.FontSize = _shellHome ? 22 : 34;
        WorkspaceTitle.FontWeight = _shellHome ? Microsoft.UI.Text.FontWeights.SemiBold : Microsoft.UI.Text.FontWeights.Bold;
        Header.CornerRadius = new CornerRadius(_shellHome ? 20 : 0);
        Header.Margin = _shellHome ? new Thickness(12, 8, 12, 0) : new Thickness(0);
        Header.ColumnSpacing = _shellHome ? 6 : 20;
        Header.Padding = _shellHome ? new Thickness(8, 6, 8, 6)
            : width < 900 ? new Thickness(16, 10, 16, 6) : new Thickness(40, 18, 40, 6);
        // On short screens the selected project pill already names the project, so the title gives its row back.
        ProjectName.Visibility = Visible(_size.Height >= 820);
        // Only where the screen has room below Projects and Workspaces, so it never sits under interactive content.
        bool desktopClock = ShellWorkHome && _screen == Screen.Home && _theme.ShowClock && _size.Height >= 960 && width >= 1200;
        if (desktopClock != (DesktopClock.Visibility == Visibility.Visible))
        {
            DesktopClock.Visibility = Visible(desktopClock);
            UpdateClock();
        }
        RenderActiveWorkspaceStatus();
        FitShellFooter();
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
        Hints.Visibility = Visible(_theme.ShowHints && _size.Width >= 760);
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
            ApplyPreferences(_preferences with { Home = view }, persist: true);
    }
}
