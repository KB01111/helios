using System.Globalization;

namespace Helios.Library;

public enum GameSource
{
    Steam,
    Windows,
    Manual,
    /// <summary>A desktop or Store app for productivity (T3 Code, an editor, a browser). Opened, never played.</summary>
    App,
}

public sealed record GameEntry(
    string Id,
    string Title,
    GameSource Source,
    string Target,
    string? Artwork = null,
    bool IsAvailable = true,
    bool IsFavorite = false,
    DateTimeOffset? LastLaunch = null,
    bool IsPinned = false)
{
    public static bool IsValidTarget(GameSource source, string value) => source switch
    {
        GameSource.Steam => uint.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out var id) && id > 0,
        GameSource.Windows => IsAppIdentity(value),
        GameSource.Manual => IsLocalProgram(value),
        // Apps are either a local program or shortcut, or a packaged app's identity.
        GameSource.App => IsLocalProgram(value) || IsAppIdentity(value),
        _ => false,
    };

    /// <summary>True for apps, which open rather than play and never start a game session.</summary>
    public bool IsApp => Source == GameSource.App;

    private static bool IsLocalProgram(string value) =>
        Path.IsPathFullyQualified(value)
        && !value.StartsWith(@"\\", StringComparison.Ordinal)
        && (Path.GetExtension(value).Equals(".exe", StringComparison.OrdinalIgnoreCase)
            || Path.GetExtension(value).Equals(".lnk", StringComparison.OrdinalIgnoreCase));

    /// <summary>True when the target is a packaged app identity (PackageFamilyName!AppId) rather than a file.</summary>
    public static bool IsPackagedTarget(string value) => IsAppIdentity(value);

    private static bool IsAppIdentity(string value)
    {
        int separator = value.IndexOf('!');
        return separator > 0 && separator < value.Length - 1
            && value[..separator].Contains('_')
            && value.All(character => char.IsAsciiLetterOrDigit(character) || character is '.' or '_' or '-' or '!')
            && value.LastIndexOf('!') == separator;
    }
}

public sealed record GameScan(IReadOnlyList<GameEntry> Games, bool Complete);
