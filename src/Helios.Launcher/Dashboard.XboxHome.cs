using Helios.Library;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private bool _xboxHomeActive;
    private HomeFocus? _xboxHomeView;

    private HomeFocus EffectiveHome => _xboxHomeActive ? _xboxHomeView ?? _preferences.Home : _preferences.Home;
    private bool XboxWorkHome => _xboxHomeActive && EffectiveHome == HomeFocus.Work;
    private bool XboxPlayHome => _xboxHomeActive && EffectiveHome == HomeFocus.Play;
    private Button SelectedHomeTab => XboxPlayHome ? XboxPlayTab : HomeTab;

    private void ShowXboxHome(HomeFocus view)
    {
        if (!_xboxHomeActive)
            return;

        if (EffectiveHome != view)
        {
            if (_screen == Screen.Home)
                PlayMenuSound(MenuCue.Switch);
            _returnFocusId = null;
        }
        _xboxHomeView = view;
        ApplyHomeFocus();
        ApplyWorkspaceGraphics();
        Navigate(Screen.Home, MenuCue.Switch);
    }

    private void RenderHomeTabs()
    {
        HomeTab.Content = _xboxHomeActive ? "Work" : "Home";
        XboxPlayTab.Visibility = Visible(_xboxHomeActive);
        bool homeTab = _screen == Screen.Home || (_screen == Screen.Details && _returnScreen == Screen.Home);
        SetTab(HomeTab, homeTab && !XboxPlayHome);
        SetTab(XboxPlayTab, homeTab && XboxPlayHome);
        AutomationPropertiesHelper.SetName(HomeTab, _xboxHomeActive && homeTab && !XboxPlayHome ? "Work, selected"
            : _xboxHomeActive ? "Work" : "Home");
        AutomationPropertiesHelper.SetName(XboxPlayTab, homeTab && XboxPlayHome ? "Play, selected" : "Play");
        SetTab(LibraryTab, !homeTab && _screen is Screen.Library or Screen.Picker or Screen.Details);
        SetTab(SettingsTab, _screen == Screen.Settings);
        RenderXboxShellLayout();
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, MoveTabIndicator);
    }

    private void RenderXboxShellLayout()
    {
        double width = _size.Width;
        XboxDock.Visibility = Visible(_xboxHomeActive && _screen == Screen.Home);
        QuickControlsButton.Visibility = Visible(_xboxHomeActive);
        PowerButton.Visibility = Visible(!_xboxHomeActive);
        BrandMark.Visibility = Visible(!_xboxHomeActive || width >= 735);
        Brand.Visibility = Visible(width >= (_xboxHomeActive ? 1120 : 900));
        Clock.Visibility = Visible(_theme.ShowClock && width >= (_xboxHomeActive ? 940 : 700));
        XboxBadge.Visibility = Visible(_xboxHomeActive && width >= 1350);
        BarActivities.Visibility = Visible(!_xboxHomeActive || width >= 1400);
        ExitLabel.Visibility = Visible(_xboxHomeActive && width >= 850);
        Header.Background = _xboxHomeActive ? ThemeBrush("HeliosShellPanel") : null;
        Header.CornerRadius = new CornerRadius(_xboxHomeActive ? 20 : 0);
        Header.Margin = _xboxHomeActive ? new Thickness(12, 8, 12, 0) : new Thickness(0);
        Header.ColumnSpacing = _xboxHomeActive ? 6 : 20;
        Header.Padding = _xboxHomeActive ? new Thickness(8, 6, 8, 6)
            : width < 900 ? new Thickness(16, 10, 16, 6) : new Thickness(40, 18, 40, 6);
        RenderActiveWorkspaceStatus();
    }

    private void RenderActiveWorkspaceStatus()
    {
        ActiveWorkspaceStatus.Text = XboxWorkHome && _screen == Screen.Home ? ActiveWorkspace?.Name ?? string.Empty : string.Empty;
        ActiveWorkspaceStatus.Visibility = Visible(_size.Width >= 1030 && ActiveWorkspaceStatus.Text.Length > 0);
    }

    private void DockSearchClicked(object sender, RoutedEventArgs args) => OpenPalette();
    private void DockExplorerClicked(object sender, RoutedEventArgs args) => OpenFileExplorer();

    private void XboxPlayClicked(object sender, RoutedEventArgs args) => ShowXboxHome(HomeFocus.Play);

    private void ApplyHomeCommand(HomeFocus view)
    {
        if (_xboxHomeActive)
            ShowXboxHome(view);
        else
            ApplyPreferences(_preferences with { Home = view }, persist: true);
    }
}
