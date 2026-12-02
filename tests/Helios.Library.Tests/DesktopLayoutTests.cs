using Helios.Library;

namespace Helios.Library.Tests;

public sealed class DesktopLayoutTests
{
    private static readonly GameEntry Code = new("app:vscode", "VS Code", GameSource.App, @"C:\Apps\Code.exe",
        LastLaunch: DateTimeOffset.Parse("2026-11-30T09:00:00Z"));
    private static readonly GameEntry Browser = new("app:edge", "Edge", GameSource.App, @"C:\Apps\Edge.exe");
    private static readonly GameEntry GoneApp = new("app:gone", "Gone", GameSource.App, @"C:\Apps\Gone.exe", IsAvailable: false);
    private static readonly GameEntry Racer = new("steam:1", "Racer", GameSource.Steam, "1",
        LastLaunch: DateTimeOffset.Parse("2026-11-28T10:00:00Z"));
    private static readonly GameEntry Puzzle = new("steam:2", "Puzzle", GameSource.Steam, "2",
        LastLaunch: DateTimeOffset.Parse("2026-11-29T10:00:00Z"));
    private static readonly GameEntry Shooter = new("steam:3", "Shooter", GameSource.Steam, "3", IsFavorite: true);
    private static readonly GameEntry Unplayed = new("steam:4", "Unplayed", GameSource.Steam, "4");
    private static readonly GameEntry Broken = new("steam:5", "Broken", GameSource.Steam, "5", IsAvailable: false,
        LastLaunch: DateTimeOffset.Parse("2026-11-30T10:00:00Z"));

    private static readonly GameEntry[] Library = [Code, Browser, GoneApp, Racer, Puzzle, Shooter, Unplayed, Broken];

    [Fact]
    public void Items_WithoutWorkspace_ShowsAvailableAppsInShelfOrder()
    {
        var items = DesktopLayout.Items(Library, null);
        Assert.Equal(["VS Code", "Edge"], items.Select(item => item.Title));
        Assert.All(items, item => Assert.Equal(DesktopItemKind.App, item.Kind));
        Assert.Same(Code, items[0].App);
    }

    [Fact]
    public void Items_WithWorkspace_KeepsItsOrderAndSkipsMissingApps()
    {
        var folder = new WorkspaceItem(WorkspaceItemKind.Folder, "src", @"C:\src");
        var site = new WorkspaceItem(WorkspaceItemKind.Website, "docs", "https://example.com");
        var command = new WorkspaceItem(WorkspaceItemKind.Command, "Focus", "plugin:helios.focus/focus.start");
        var workspace = new Workspace("dev", "Development", Workspace.Icons[0],
        [
            folder,
            new WorkspaceItem(WorkspaceItemKind.App, "Edge", Browser.Id),
            new WorkspaceItem(WorkspaceItemKind.App, "Gone", GoneApp.Id),
            new WorkspaceItem(WorkspaceItemKind.App, "Missing", "app:missing"),
            site,
            command,
            new WorkspaceItem(WorkspaceItemKind.App, "Edge again", Browser.Id),
        ]);

        var items = DesktopLayout.Items(Library, workspace);

        Assert.Equal([DesktopItemKind.Folder, DesktopItemKind.App, DesktopItemKind.Website, DesktopItemKind.Command],
            items.Select(item => item.Kind));
        Assert.Same(folder, items[0].Item);
        Assert.Same(Browser, items[1].App);
        Assert.Equal(items.Count, items.Select(item => item.Key).Distinct().Count());
        Assert.NotEqual(items[0].Glyph, items[2].Glyph);
    }

    [Fact]
    public void Items_EmptyWorkspace_IsEmptyNotEveryApp()
    {
        var workspace = new Workspace("empty", "Empty", Workspace.Icons[0], []);
        Assert.Empty(DesktopLayout.Items(Library, workspace));
    }

    [Fact]
    public void Items_AreCapped()
    {
        var apps = Enumerable.Range(0, DesktopLayout.MaxIcons + 10)
            .Select(index => new GameEntry($"app:{index}", $"App {index:D3}", GameSource.App, $@"C:\Apps\{index}.exe"))
            .ToArray();
        Assert.Equal(DesktopLayout.MaxIcons, DesktopLayout.Items(apps, null).Count);
    }

    [Fact]
    public void RecentGames_NewestFirstThenFavoritesThenTitleWithoutAppsOrUnavailable()
    {
        Assert.Equal(["Puzzle", "Racer", "Shooter", "Unplayed"], DesktopLayout.RecentGames(Library, 5).Select(game => game.Title));
        Assert.Equal(["Puzzle"], DesktopLayout.RecentGames(Library, 1).Select(game => game.Title));
        Assert.Empty(DesktopLayout.RecentGames(Library, 0));
        Assert.Equal(["Unplayed"], DesktopLayout.RecentGames([Code, Unplayed], 4).Select(game => game.Title));
    }

    private sealed record Window(int Handle, string? App);

    [Fact]
    public void GroupWindows_OneIconPerAppInZOrder()
    {
        Window[] windows = [new(1, "code.exe"), new(2, "edge.exe"), new(3, "CODE.EXE"), new(4, null), new(5, null), new(6, "edge.exe")];

        var groups = DesktopLayout.GroupWindows(windows, window => window.App);

        Assert.Equal([[1, 3], [2, 6], [4], [5]], groups.Select(group => group.Windows.Select(window => window.Handle).ToArray()));
        Assert.Equal(1, groups[0].Front.Handle);
    }

    [Fact]
    public void GroupWindows_LimitsAppsButKeepsWindowsOfListedApps()
    {
        Window[] windows = [new(1, "a"), new(2, "b"), new(3, "c"), new(4, "a")];

        var groups = DesktopLayout.GroupWindows(windows, window => window.App, limit: 2);

        Assert.Equal(["a", "b"], groups.Select(group => group.Key));
        Assert.Equal(2, groups[0].Windows.Count);
    }

    [Theory]
    [InlineData(6, "Good morning")]
    [InlineData(12, "Good afternoon")]
    [InlineData(19, "Good evening")]
    [InlineData(23, "Working late")]
    [InlineData(2, "Working late")]
    public void Greeting_FollowsTheTimeOfDay(int hour, string expected) => Assert.Equal(expected, DesktopLayout.Greeting(hour));
}
