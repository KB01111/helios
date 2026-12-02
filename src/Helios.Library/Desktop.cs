namespace Helios.Library;

/// <summary>What a desktop icon opens.</summary>
public enum DesktopItemKind { App, Folder, Website, Command }

/// <summary>
/// One icon on the Home desktop: an app from the library, or a workspace's folder, website or command.
/// </summary>
/// <param name="Key">Stable across refreshes, so focus survives a library rescan.</param>
/// <param name="App">The library entry for <see cref="DesktopItemKind.App"/> icons.</param>
/// <param name="Item">The workspace item for folders, websites and commands.</param>
public sealed record DesktopItem(DesktopItemKind Kind, string Key, string Title, GameEntry? App = null, WorkspaceItem? Item = null)
{
    /// <summary>Segoe Fluent Icons glyph for icons that have no picture of their own.</summary>
    public string Glyph => Kind switch
    {
        DesktopItemKind.Folder => "",
        DesktopItemKind.Website => "",
        DesktopItemKind.Command => "",
        _ => "",
    };
}

/// <summary>An app with open windows, as the dock shows it: one icon per app, most recently used window first.</summary>
/// <typeparam name="T">The window type (the shell's TaskWindow; plain records in tests).</typeparam>
public sealed record DockGroup<T>(string Key, IReadOnlyList<T> Windows)
{
    public T Front => Windows[0];
}

/// <summary>
/// Pure rules for the desktop-style Home: which icons sit on the desktop, which games the "Jump back in" widget offers,
/// how open windows group on the dock, and the greeting above the clock.
/// </summary>
public static class DesktopLayout
{
    /// <summary>More icons than this would no longer read as a desktop; the Library has the rest.</summary>
    public const int MaxIcons = 48;

    /// <summary>The dock keeps this many running apps; the app switcher lists every window.</summary>
    public const int MaxDockApps = 10;

    /// <summary>
    /// Desktop icons. Without a workspace: every available app, in the Apps shelf order. With one: its items in the
    /// workspace's own order, apps resolved against the library (missing or unavailable apps are left out, there is
    /// nothing to open), followed by its folders, sites and commands where the user put them.
    /// </summary>
    public static IReadOnlyList<DesktopItem> Items(IReadOnlyList<GameEntry> games, Workspace? workspace)
    {
        if (workspace is null)
            return LibraryViews.Apps(games).Take(MaxIcons).Select(AppItem).ToArray();
        var byId = games.Where(game => game.IsAvailable).GroupBy(game => game.Id, StringComparer.Ordinal)
            .ToDictionary(group => group.Key, group => group.First(), StringComparer.Ordinal);
        var items = new List<DesktopItem>();
        var seen = new HashSet<string>(StringComparer.Ordinal);
        foreach (var item in workspace.Items)
        {
            DesktopItem? icon = item.Kind switch
            {
                WorkspaceItemKind.App => byId.GetValueOrDefault(item.Target) is { } app ? AppItem(app) : null,
                WorkspaceItemKind.Folder => new DesktopItem(DesktopItemKind.Folder, $"folder:{item.Target}", item.Title, Item: item),
                WorkspaceItemKind.Website => new DesktopItem(DesktopItemKind.Website, $"site:{item.Target}", item.Title, Item: item),
                _ => new DesktopItem(DesktopItemKind.Command, $"command:{item.Target}", item.Title, Item: item),
            };
            if (icon is not null && seen.Add(icon.Key))
                items.Add(icon);
            if (items.Count == MaxIcons)
                break;
        }
        return items;
    }

    private static DesktopItem AppItem(GameEntry app) => new(DesktopItemKind.App, $"app:{app.Id}", app.Title, App: app);

    /// <summary>
    /// The games widget: games played from Helios, newest first, then favorites, then the rest by title, so a fresh
    /// library still has something to offer. Apps and unavailable games are left out.
    /// </summary>
    public static IReadOnlyList<GameEntry> RecentGames(IEnumerable<GameEntry> games, int count) => count <= 0 ? []
        : LibraryViews.HomeShelf(games.Where(game => game.IsAvailable), count);

    /// <summary>
    /// Groups open windows by app, keeping Z order: the app whose window is most recent comes first, and inside a
    /// group the most recent window leads. Windows without a key (no icon source) each stand alone.
    /// </summary>
    public static IReadOnlyList<DockGroup<T>> GroupWindows<T>(IEnumerable<T> windows, Func<T, string?> key, int limit = MaxDockApps)
    {
        var groups = new List<(string Key, List<T> Windows)>();
        var index = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase);
        int loose = 0;
        foreach (var window in windows)
        {
            string? app = key(window);
            string id = string.IsNullOrWhiteSpace(app) ? $"\0window:{loose++}" : app;
            if (index.TryGetValue(id, out int at))
            {
                groups[at].Windows.Add(window);
                continue;
            }
            if (groups.Count == limit)
                continue;
            index[id] = groups.Count;
            groups.Add((id, [window]));
        }
        return groups.Select(group => new DockGroup<T>(group.Key, group.Windows)).ToArray();
    }

    /// <summary>The line above the desktop clock.</summary>
    public static string Greeting(int hour) => hour switch
    {
        >= 5 and < 12 => "Good morning",
        >= 12 and < 18 => "Good afternoon",
        >= 18 and < 23 => "Good evening",
        _ => "Working late",
    };
}
