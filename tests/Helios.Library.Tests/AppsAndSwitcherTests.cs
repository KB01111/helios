using Helios.Library;

namespace Helios.Library.Tests;

public sealed class ProductivityAppsTests
{
    [Theory]
    [InlineData("T3 Code", "t3code")]
    [InlineData("T3 Code (Beta)", "t3code")]
    [InlineData("Visual Studio Code", "vscode")]
    [InlineData("Visual Studio Code - Insiders", "vscode")]
    [InlineData("Visual Studio 2026", "visualstudio")]
    [InlineData("Antigravity", "antigravity")]
    [InlineData("OpenCode", "opencode")]
    [InlineData("Claude", "claude")]
    [InlineData("Claude Code", "claude-code")]
    [InlineData("Devin", "windsurf")]
    [InlineData("Terminal", "terminal")]
    [InlineData("Zen", "zen")]
    [InlineData("Notepad++", "notepadplusplus")]
    [InlineData("Outlook (new)", "outlook")]
    public void RecognizesWorkApps(string name, string key) => Assert.Equal(key, ProductivityApps.Match(name)?.Key);

    [Theory]
    [InlineData("Zen Private Browsing")]
    [InlineData("Uninstall T3 Code")]
    [InlineData("Visual Studio Installer")]
    [InlineData("T3 Codex")]
    [InlineData("Steam")]
    [InlineData("")]
    [InlineData(null)]
    public void IgnoresEverythingElse(string? name) => Assert.Null(ProductivityApps.Match(name));

    [Fact]
    public void T3CodeLeadsTheShelfAndHandAddedAppsFollowSuggestions()
    {
        Assert.Equal(0, ProductivityApps.Rank("app:t3code"));
        Assert.True(ProductivityApps.Rank("app:vscode") < ProductivityApps.Rank("app:spotify"));
        Assert.Equal(int.MaxValue, ProductivityApps.Rank("app:user:ABC"));
        Assert.Equal(int.MaxValue, ProductivityApps.Rank("steam:42"));
    }

    [Fact]
    public void PrefersTheExactShortcutName()
    {
        Assert.True(ProductivityApps.Prefer("Visual Studio Code", "Visual Studio Code - Insiders"));
        Assert.False(ProductivityApps.Prefer("T3 Code (Beta) Nightly", "T3 Code (Beta)"));
    }

    [Theory]
    [InlineData(@"C:\Users\p\AppData\Local\Programs\t3code\T3 Code (Beta).exe", true)]
    [InlineData(@"C:\Program Files\Microsoft VS Code\Code.exe", true)]
    [InlineData(@"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", true)]
    [InlineData(@"D:\Games\Hollow\hollow.exe", false)]
    [InlineData(null, false)]
    public void KnowsWorkAppProcesses(string? path, bool known) => Assert.Equal(known, ProductivityApps.IsKnownProcess(path));

    [Theory]
    [InlineData(@"C:\Users\p\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\T3 Code (Beta).lnk", true)]
    [InlineData("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", true)]
    [InlineData(@"C:\Tools\script.cmd", false)]
    [InlineData("terminal:codex", true)]
    [InlineData("terminal:claude & calc", false)]
    [InlineData("terminal:cmd", false)]
    [InlineData("ms-settings:display", false)]
    public void AppTargetsArePathsOrPackageIdentities(string target, bool valid) =>
        Assert.Equal(valid, GameEntry.IsValidTarget(GameSource.App, target));
}

public sealed class AppViewsTests
{
    private static readonly GameEntry Game = new("steam:1", "Alpha", GameSource.Steam, "1", IsFavorite: true);
    private static readonly GameEntry T3 = new("app:t3code", "T3 Code (Beta)", GameSource.App, @"C:\A\T3 Code (Beta).lnk");
    private static readonly GameEntry Code = new("app:vscode", "Visual Studio Code", GameSource.App, @"C:\A\Code.lnk", IsFavorite: true);
    private static readonly GameEntry Spotify = new("app:spotify", "Spotify", GameSource.App, @"C:\A\Spotify.lnk",
        LastLaunch: DateTimeOffset.Parse("2026-11-29T10:00:00Z"));
    private static readonly GameEntry Mine = new("app:user:X", "Blender", GameSource.App, @"C:\A\Blender.lnk");
    private static readonly GameEntry Gone = new("app:zed", "Zed", GameSource.App, @"C:\A\Zed.lnk", IsAvailable: false);

    [Fact]
    public void AppsStayOffTheGameShelves()
    {
        GameEntry[] all = [Game, T3, Code, Spotify];
        Assert.Equal(["Alpha"], LibraryViews.HomeShelf(all).Select(entry => entry.Title));
        Assert.Equal(["Alpha"], LibraryViews.Favorites(all).Select(entry => entry.Title));
        Assert.Equal(["Alpha"], LibraryViews.Filter(all, null, LibraryFilter.All).Select(entry => entry.Title));
        Assert.Equal(3, LibraryViews.Filter(all, null, LibraryFilter.Apps).Count);
    }

    [Fact]
    public void AppsShelfPutsRecentThenSuggestedThenHandAdded()
    {
        var shelf = LibraryViews.Apps([Mine, Code, Gone, T3, Spotify, Game]);
        Assert.Equal(["Spotify", "T3 Code (Beta)", "Visual Studio Code", "Blender"], shelf.Select(entry => entry.Title));
    }

    [Fact]
    public void CodingActionUsesT3UntilAnInstalledOverrideIsChosen()
    {
        var installed = ProductivityApps.InstalledCodingApps([Code, Spotify, Game, T3, Gone]);

        Assert.Equal([T3, Code], installed);
        Assert.Equal(T3, ProductivityApps.ResolveCodingApp(installed, null));
        Assert.Equal(Code, ProductivityApps.ResolveCodingApp(installed, Code.Id));
        Assert.Equal(T3, ProductivityApps.ResolveCodingApp(installed, Gone.Id));
        Assert.Equal(Code, ProductivityApps.ResolveCodingApp([Code], null));
        Assert.Null(ProductivityApps.ResolveCodingApp([], null));
    }

    [Fact]
    public void ScansKeepHandAddedAppsAvailable()
    {
        using var directory = new TempDirectory();
        var store = new LibraryStore(Path.Combine(directory.Path, "library.db"));
        store.AddPinnedGame(Mine);
        store.ApplyScan(GameSource.App, [T3], complete: true);
        store.ApplyScan(GameSource.App, [], complete: true);
        var apps = store.ReadGames().ToDictionary(entry => entry.Id);
        Assert.True(apps[Mine.Id].IsAvailable);
        Assert.True(apps[Mine.Id].IsPinned);
        Assert.False(apps[T3.Id].IsAvailable);
        Assert.Throws<ArgumentException>(() => store.AddPinnedGame(Game));
    }

    private sealed class TempDirectory : IDisposable
    {
        public string Path { get; } = Directory.CreateTempSubdirectory("helios-apps-").FullName;

        public void Dispose()
        {
            Microsoft.Data.Sqlite.SqliteConnection.ClearAllPools();
            try
            {
                Directory.Delete(Path, recursive: true);
            }
            catch (IOException)
            {
            }
        }
    }
}

public sealed class SwitcherTests
{
    private static WindowFacts Window(string title = "T3 Code", bool visible = true, bool cloaked = false, bool slot = true,
        bool tool = false, bool app = false, bool noActivate = false, string? className = "Chrome_WidgetWin_1") =>
        new(visible, cloaked, slot, tool, app, noActivate, title, className);

    [Fact]
    public void ListsTheWindowsAltTabWould()
    {
        Assert.True(SwitcherPolicy.IsCandidate(Window()));
        Assert.False(SwitcherPolicy.IsCandidate(Window(visible: false)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(cloaked: true)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(slot: false)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(title: " ")));
        Assert.False(SwitcherPolicy.IsCandidate(Window(tool: true)));
        Assert.True(SwitcherPolicy.IsCandidate(Window(tool: true, app: true)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(noActivate: true)));
        Assert.False(SwitcherPolicy.IsCandidate(Window(title: "Program Manager", className: "Progman")));
    }

    [Fact]
    public void OpensOnThePreviousWindowLikeAltTab()
    {
        Assert.Equal(1, SwitcherPolicy.InitialSelection(4, frontIsListed: true));
        Assert.Equal(0, SwitcherPolicy.InitialSelection(4, frontIsListed: false));
        Assert.Equal(0, SwitcherPolicy.InitialSelection(1, frontIsListed: true));
    }

    [Fact]
    public void SmallSetsSitOnAnArcAndLargeSetsFillTheCircle()
    {
        Assert.Equal(72, RingLayout.Step(2));
        Assert.Equal(60, RingLayout.Step(6));
        Assert.False(RingLayout.IsFullCircle(3));
        Assert.True(RingLayout.IsFullCircle(8));
        Assert.Equal(2, RingLayout.Wrap(-1, 3));
        Assert.Equal(0, RingLayout.Wrap(3, 3));
    }

    [Fact]
    public void TheRingTurnsTheShortWayAcrossTheSeam()
    {
        // Eight apps, 45 degrees apart: from the last back to the first keeps turning forward.
        Assert.Equal(360, RingLayout.Target(315, 0, 8, direction: 1));
        Assert.Equal(-45, RingLayout.Target(0, 7, 8, direction: -1));
        Assert.Equal(720 + 90, RingLayout.Target(720 + 45, 2, 8, direction: 1));
        // Exactly opposite follows the push.
        Assert.Equal(-180, RingLayout.Target(0, 3, 6, direction: -1));
        Assert.Equal(180, RingLayout.Target(0, 3, 6, direction: 1));
        // An arc has no seam: it turns back.
        Assert.Equal(0, RingLayout.Target(144, 0, 3, direction: 1));
    }

    [Fact]
    public void EmphasisPeaksAtTheTopAndFallsOffQuickly()
    {
        Assert.Equal(RingLayout.MaxScale, RingLayout.ScaleAt(0), 3);
        Assert.Equal(RingLayout.MinScale, RingLayout.ScaleAt(180), 3);
        Assert.Equal(RingLayout.ScaleAt(40), RingLayout.ScaleAt(-40), 4);
        Assert.Equal(RingLayout.ScaleAt(10), RingLayout.ScaleAt(370), 4);
        Assert.True(RingLayout.OpacityAt(90) < .55f);
        Assert.Equal(1, RingLayout.OpacityAt(0), 3);
    }

    [Theory]
    [InlineData(853, 533, 3)]
    [InlineData(1280, 800, 12)]
    [InlineData(1920, 1080, 6)]
    [InlineData(3840, 2160, 12)]
    public void TheRingFitsTheScreenAndThePreviewFitsTheRing(double width, double height, int count)
    {
        var metrics = RingLayout.Measure(width, height, count);
        float extent = 2 * metrics.Radius + metrics.IconSize * RingLayout.MaxScale;
        Assert.True(extent <= Math.Min(width, height), $"ring {extent} exceeds {Math.Min(width, height)}");
        float spacing = 2 * MathF.PI * metrics.Radius / Math.Max(count, RingLayout.FullCircleCount);
        Assert.True(metrics.IconSize * 1.25f <= spacing, "icons would touch");
        float halfDiagonal = MathF.Sqrt(metrics.PreviewWidth * metrics.PreviewWidth + metrics.PreviewHeight * metrics.PreviewHeight) / 2;
        Assert.True(halfDiagonal + metrics.IconSize * RingLayout.MaxScale / 2 <= metrics.Radius, "preview overlaps the icons");
        Assert.True(metrics.PreviewWidth > 120);
    }
}

public sealed class XboxModeRouteTests
{
    [Fact]
    public void DesktopAppsInXboxModeOpenTheSwitcher()
    {
        var editor = new ForegroundApp(false, @"C:\Programs\t3code\T3 Code (Beta).exe", CoversMonitor: true, IsKnownApp: true);
        Assert.Equal(OverlayRoute.App, OverlayPolicy.Route(editor, xboxMode: true));
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(editor with { CoversMonitor = false }, xboxMode: false));

        var windowed = new ForegroundApp(false, @"C:\Tools\tool.exe", CoversMonitor: false);
        Assert.Equal(OverlayRoute.App, OverlayPolicy.Route(windowed, xboxMode: true));
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(windowed));

        var game = new ForegroundApp(false, @"D:\Games\game.exe", CoversMonitor: true);
        Assert.Equal(OverlayRoute.Game, OverlayPolicy.Route(game, xboxMode: true));

        var shell = new ForegroundApp(false, @"C:\Windows\explorer.exe", CoversMonitor: false);
        Assert.Equal(OverlayRoute.None, OverlayPolicy.Route(shell, xboxMode: true));
    }

    [Fact]
    public void ProfilesGateTheSwitcherEffects()
    {
        var performance = GraphicsProfile.For(GraphicsQuality.Performance, true, true);
        Assert.False(performance.LivePreview);
        Assert.False(performance.RingGlow);
        var balanced = GraphicsProfile.For(GraphicsQuality.Balanced, true, true);
        Assert.True(balanced.LivePreview);
        Assert.True(balanced.RingGlow);
        Assert.False(GraphicsProfile.For(GraphicsQuality.Ultra, animationsEnabled: false, true).RingGlow);
    }
}
