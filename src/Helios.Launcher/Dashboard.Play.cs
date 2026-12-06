using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Xaml;
using WinRT.Interop;

namespace Helios_Launcher;

public sealed partial class Dashboard
{
    private GameEntry? _playGame;
    private TaskWindow? _playWindow;
    private GameSession? _playSession;
    private bool _canSwitchToGame;
    private int _playCheck;

    private async Task RefreshPlayHeroAsync()
    {
        int check = ++_playCheck;
        if (_closed || _screen != Screen.Home || !ShellPlayHome)
            return;

        if (!_windowActive || _session is not { } session)
        {
            RenderPlayHero(LibraryViews.RecentGame(_games));
            return;
        }

        var game = _games.FirstOrDefault(entry => entry.Id == session.Game.Id) ?? session.Game;
        var target = TaskWindows.List(new HashSet<nint> { WindowNative.GetWindowHandle(_window) }, limit: 1,
            match: window => game.Source switch
            {
                GameSource.Windows => string.Equals(window.IconSource, @"shell:AppsFolder\" + game.Target, StringComparison.OrdinalIgnoreCase),
                GameSource.Manual => window.ProcessId == _sessionPid && (session.HasManualProcess
                    || string.Equals(window.ProcessPath, game.Target, StringComparison.OrdinalIgnoreCase)),
                GameSource.Steam => window.ProcessId == _sessionPid && OverlayPolicy.IsSteam(window.ProcessPath),
                _ => false,
            }).FirstOrDefault();

        if (target is not null && game.Source == GameSource.Steam)
        {
            var previous = _playWindow;
            if (!ReferenceEquals(_playSession, session) || previous is null || previous.Handle != target.Handle
                || previous.ProcessId != target.ProcessId)
            {
                RenderPlayHero(game);
                HeroActionText.Text = "Checking game…";
                HeroAction.IsEnabled = false;
                bool verified = await Task.Run(() => SteamLibrary.MatchesInstalledGame(target.ProcessPath, game.Target));
                if (_closed || check != _playCheck || !ShellPlayHome || _screen != Screen.Home || !_windowActive)
                    return;
                if (!verified || !ReferenceEquals(_session, session) || _sessionPid != target.ProcessId || !TaskWindows.IsSameWindow(target))
                    target = null;
            }
        }

        if (target is null)
            RenderPlayHero(LibraryViews.RecentGame(_games));
        else
            RenderPlayHero(game, target, session);
    }

    private void RenderPlayHero(GameEntry? game, TaskWindow? window = null, GameSession? session = null)
    {
        bool sameWindow = window is not null && window == _playWindow && ReferenceEquals(session, _playSession);
        if (!sameWindow)
            _canSwitchToGame = false;
        _playGame = game;
        _playWindow = window;
        _playSession = session;
        UpdateHero(game);
        HeroBrowse.Visibility = Visible(game is not null);
        int playable = game is null ? _games.Count(entry => !entry.IsApp && entry.IsAvailable) : 0;
        if (playable > 0)
        {
            // Nothing played yet, but the library is not empty: don't ask the person to import games they already have,
            // and don't repeat the shelf's "Your games" title.
            HeroTitle.Text = "Ready to play";
            HeroDescription.Text = playable == 1 ? "1 game in your library. Pick it below to start."
                : $"{playable} games in your library. Pick one below to start.";
        }
        if (window is not null)
        {
            HeroDescription.Text = "Running";
            HeroActionText.Text = _canSwitchToGame ? "Switch apps" : "Resume";
            HeroAction.IsEnabled = true;
        }
        else
            HeroActionText.Text = game is null ? "Browse games" : "Play again";
    }

    private async Task RunPlayActionAsync()
    {
        if (_playWindow is not { } window)
        {
            if (_playGame is { } game)
                await LaunchAsync(game, HeroAction);
            else
                ShowGameLibrary();
            return;
        }

        if (!ReferenceEquals(_playSession, _session) || !TaskWindows.IsSameWindow(window)
            || (_playGame?.Source != GameSource.Windows && window.ProcessId != _sessionPid))
        {
            Status.Text = "Game window is unavailable.";
            await RefreshPlayHeroAsync();
            return;
        }
        if (_canSwitchToGame)
        {
            OpenSwitcher(controller: _controllerInput);
            return;
        }
        if (TaskWindows.Activate(window.Handle))
            return;

        _canSwitchToGame = true;
        HeroActionText.Text = "Switch apps";
        Status.Text = "Windows could not bring the game forward. Choose its window in Switch apps.";
    }

    private void ShowGameLibrary()
    {
        ShowAllGames();
        Navigate(Screen.Library, MenuCue.Switch);
    }

    private void HeroBrowseClicked(object sender, RoutedEventArgs args) => ShowGameLibrary();
}
