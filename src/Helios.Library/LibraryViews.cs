namespace Helios.Library;

public enum LibraryFilter
{
    All,
    Steam,
    Windows,
    Manual,
    Favorites,
    Apps,
}

/// <summary>Pure ordering and filtering rules for the launcher views.</summary>
public static class LibraryViews
{
    public static IReadOnlyList<LibraryFilter> Filters { get; } = Enum.GetValues<LibraryFilter>();

    public static GameEntry? RecentGame(IEnumerable<GameEntry> entries) => entries
        .Where(game => !game.IsApp && game.IsAvailable && game.LastLaunch is not null)
        .OrderByDescending(game => game.LastLaunch)
        .ThenBy(game => game.Id, StringComparer.Ordinal)
        .FirstOrDefault();

    public static string Label(LibraryFilter filter) => filter switch
    {
        LibraryFilter.Steam => "Steam",
        LibraryFilter.Windows => "Xbox & Store",
        LibraryFilter.Manual => "Manual",
        LibraryFilter.Favorites => "Favorites",
        LibraryFilter.Apps => "Apps",
        _ => "All games",
    };

    /// <summary>
    /// The Home shelf: recently launched games first (newest first), then favorites, then everything else by title.
    /// Unavailable games sink to the end so the first tile is always playable when possible.
    /// </summary>
    public static IReadOnlyList<GameEntry> HomeShelf(IEnumerable<GameEntry> games, int limit = 24) =>
        games
            .Where(game => !game.IsApp)
            .OrderBy(game => game.IsAvailable ? 0 : 1)
            .ThenBy(game => game.LastLaunch is null ? 1 : 0)
            .ThenByDescending(game => game.LastLaunch)
            .ThenBy(game => game.IsFavorite ? 0 : 1)
            .ThenBy(game => game.Title, StringComparer.CurrentCultureIgnoreCase)
            .Take(limit)
            .ToList();

    public static IReadOnlyList<GameEntry> Favorites(IEnumerable<GameEntry> games) =>
        games.Where(game => game.IsFavorite && !game.IsApp)
            .OrderBy(game => game.Title, StringComparer.CurrentCultureIgnoreCase)
            .ToList();

    /// <summary>
    /// The Apps shelf: recently opened apps first, then the suggested apps in catalog order (T3 Code leads), then
    /// apps added by hand by title. Unavailable apps are left out; there is nothing to open.
    /// </summary>
    public static IReadOnlyList<GameEntry> Apps(IEnumerable<GameEntry> games) =>
        games
            .Where(game => game.IsApp && game.IsAvailable)
            .OrderBy(game => game.LastLaunch is null ? 1 : 0)
            .ThenByDescending(game => game.LastLaunch)
            .ThenBy(game => ProductivityApps.Rank(game.Id))
            .ThenBy(game => game.Title, StringComparer.CurrentCultureIgnoreCase)
            .ToList();

    public static IReadOnlyList<GameEntry> Filter(IEnumerable<GameEntry> games, string? query, LibraryFilter filter)
    {
        string search = query?.Trim() ?? string.Empty;
        return games
            .Where(game => search.Length == 0 || game.Title.Contains(search, StringComparison.CurrentCultureIgnoreCase))
            .Where(game => filter switch
            {
                LibraryFilter.Steam => game.Source == GameSource.Steam,
                LibraryFilter.Windows => game.Source == GameSource.Windows,
                LibraryFilter.Manual => game.Source == GameSource.Manual,
                LibraryFilter.Favorites => game.IsFavorite,
                LibraryFilter.Apps => game.IsApp,
                // "All games" means games: apps live under their own filter and shelf.
                _ => !game.IsApp,
            })
            .ToList();
    }

    public static LibraryFilter Cycle(LibraryFilter current, int step)
    {
        int count = Filters.Count;
        return Filters[(((int)current + step) % count + count) % count];
    }
}
