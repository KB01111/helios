using System.Text.Json;
using System.Text.Json.Serialization;

namespace Helios.Library;

public enum WorkspaceItemKind
{
    /// <summary>An app or game from the library, by library id (for example <c>app:vscode</c>).</summary>
    App,
    /// <summary>A project or folder, opened in File Explorer or the workspace's editor.</summary>
    Folder,
    /// <summary>An http or https address.</summary>
    Website,
    /// <summary>A command palette command, for example <c>plugin:helios.focus/focus.start</c>.</summary>
    Command,
}

/// <param name="LaunchOnOpen">Started when the workspace opens. Off by default: opening a workspace never launches
/// everything in it unless the user marked those items.</param>
public sealed record WorkspaceItem(WorkspaceItemKind Kind, string Title, string Target, bool LaunchOnOpen = false);

/// <summary>
/// A named set of apps, folders, sites and commands for one kind of work. In Xbox mode a workspace is a logical group
/// of full-screen apps; on the desktop it can later also carry window layouts.
/// </summary>
/// <param name="Graphics">Graphics quality while this workspace is active, or null to keep the global setting.</param>
public sealed record Workspace(
    string Id,
    string Name,
    string Icon,
    IReadOnlyList<WorkspaceItem> Items,
    string? Accent = null,
    GraphicsQuality? Graphics = null,
    string? ProjectRoot = null)
{
    public const int MaxNameLength = 48;
    public const int MaxItems = 64;

    /// <summary>Segoe Fluent Icons glyphs offered for workspaces.</summary>
    public static IReadOnlyList<string> Icons { get; } =
        ["", "", "", "", "", "", "", "", "", ""];

    [JsonIgnore]
    public IEnumerable<WorkspaceItem> LaunchItems => Items.Where(item => item.LaunchOnOpen);

    /// <summary>Validates and clamps a workspace from a file or an older version. Returns null when unusable.</summary>
    public Workspace? Normalize()
    {
        string name = (Name ?? string.Empty).Trim();
        if (name.Length == 0 || !IsValidId(Id))
            return null;
        if (name.Length > MaxNameLength)
            name = name[..MaxNameLength];
        var items = (Items ?? []).Where(IsValidItem).Take(MaxItems).ToArray();
        string icon = Icons.Contains(Icon) ? Icon : Icons[0];
        string? accent = Accent is not null && ConsoleTheme.TryParseColor(Accent, out _) ? Accent : null;
        var graphics = Graphics is { } quality && Enum.IsDefined(quality) ? quality : (GraphicsQuality?)null;
        return this with
        {
            Name = name,
            Icon = icon,
            Items = items,
            Accent = accent,
            Graphics = graphics,
            ProjectRoot = NormalizeProjectRoot(ProjectRoot),
        };
    }

    public static string? NormalizeProjectRoot(string? path)
    {
        if (path is not { Length: >= 3 and <= 1024 } || !char.IsAsciiLetter(path[0]) || path[1] != ':'
            || path[2] is not ('\\' or '/') || path.AsSpan(2).IndexOfAny("\"<>|:*?".AsSpan()) >= 0
            || path.Any(char.IsControl))
            return null;

        if (!OperatingSystem.IsWindows())
            return NormalizeWindowsDrivePath(path);

        try
        {
            var fullPath = Path.GetFullPath(path);
            return fullPath.Length <= 1024 ? Path.TrimEndingDirectorySeparator(fullPath) : null;
        }
        catch (Exception error) when (error is ArgumentException or IOException or NotSupportedException)
        {
            return null;
        }
    }

    private static string? NormalizeWindowsDrivePath(string path)
    {
        var segments = new List<string>();
        foreach (string segment in path[3..].Split(['\\', '/'], StringSplitOptions.RemoveEmptyEntries))
        {
            if (segment == ".")
                continue;
            if (segment == "..")
            {
                if (segments.Count > 0)
                    segments.RemoveAt(segments.Count - 1);
                continue;
            }
            segments.Add(segment);
        }
        string normalized = segments.Count == 0
            ? path[..2] + "\\"
            : path[..2] + "\\" + string.Join('\\', segments);
        return normalized.Length <= 1024 ? normalized : null;
    }

    public static bool IsValidId(string? id) =>
        !string.IsNullOrEmpty(id) && id.Length <= 40 && id.All(c => c is >= 'a' and <= 'z' or >= '0' and <= '9' or '-');

    public static bool IsValidItem(WorkspaceItem? item)
    {
        if (item is null || string.IsNullOrWhiteSpace(item.Title) || item.Title.Length > 80
            || string.IsNullOrWhiteSpace(item.Target) || item.Target.Length > 1024)
            return false;
        return item.Kind switch
        {
            WorkspaceItemKind.App => item.Target.Length <= 300,
            WorkspaceItemKind.Folder => Path.IsPathFullyQualified(item.Target),
            WorkspaceItemKind.Website => Uri.TryCreate(item.Target, UriKind.Absolute, out var uri)
                && (uri.Scheme == Uri.UriSchemeHttps || uri.Scheme == Uri.UriSchemeHttp),
            WorkspaceItemKind.Command => PaletteIds.IsValid(item.Target),
            _ => false,
        };
    }

    /// <summary>A new id derived from the name, unique among <paramref name="taken"/>.</summary>
    public static string NewId(string name, IEnumerable<string> taken)
    {
        var used = taken.ToHashSet(StringComparer.Ordinal);
        string slug = new string(name.ToLowerInvariant().Select(c => c is >= 'a' and <= 'z' or >= '0' and <= '9' ? c : '-').ToArray()).Trim('-');
        while (slug.Contains("--", StringComparison.Ordinal))
            slug = slug.Replace("--", "-", StringComparison.Ordinal);
        if (slug.Length == 0)
            slug = "workspace";
        if (slug.Length > 32)
            slug = slug[..32].TrimEnd('-');
        string id = slug;
        for (int n = 2; used.Contains(id); n++)
            id = $"{slug}-{n}";
        return id;
    }

    /// <summary>
    /// The workspaces a new install starts with. App items point at the catalog ids on the Apps shelf; ones that are
    /// not installed simply do not show.
    /// </summary>
    public static IReadOnlyList<Workspace> Defaults { get; } =
    [
        new("development", "Development", "", Apps([.. ProductivityApps.CodingAppKeys, "terminal", "warp", "wezterm", "explorer"])),
        new("communication", "Communication", "", Apps("outlook", "teams", "slack", "discord")),
        new("research", "Research", "", Apps("edge", "chrome", "firefox", "brave", "zen", "obsidian", "notion", "onenote")),
        new("business", "Business", "", Apps("word", "excel", "powerpoint", "outlook")),
        new("focus", "Focus", "",
            [new(WorkspaceItemKind.Command, "Start a focus session", "plugin:helios.focus/focus.start")], Graphics: GraphicsQuality.Performance),
        new("entertainment", "Entertainment", "", Apps("spotify")),
        new("gaming", "Gaming", "", [new(WorkspaceItemKind.Command, "Open the Gaming Center", "helios.gaming")]),
    ];

    private static WorkspaceItem[] Apps(params string[] keys) =>
        keys.Select(key => new WorkspaceItem(WorkspaceItemKind.App, key, ProductivityApps.IdPrefix + key)).ToArray();
}

/// <summary>The <c>.helios-workspaces.json</c> export format.</summary>
public sealed record WorkspaceDocument(string Schema, int Version, IReadOnlyList<Workspace> Workspaces)
{
    public const string SchemaName = "helios.workspaces";
    public const int CurrentVersion = 1;
    public const string FileExtension = ".helios-workspaces.json";
    private const int MaxJsonLength = 512 * 1024;

    public static string Export(IEnumerable<Workspace> workspaces) =>
        JsonSerializer.Serialize(new WorkspaceDocument(SchemaName, CurrentVersion, workspaces.ToArray()), SharedFileJson.Default.WorkspaceDocument);

    /// <summary>
    /// Parses an export. Invalid workspaces and items are dropped, ids that clash with <paramref name="existingIds"/>
    /// are renamed, and a file from a newer major version is refused rather than half-read.
    /// </summary>
    public static IReadOnlyList<Workspace>? Import(string? json, IEnumerable<string> existingIds)
    {
        if (string.IsNullOrWhiteSpace(json) || json.Length > MaxJsonLength)
            return null;
        WorkspaceDocument? document;
        try
        {
            document = JsonSerializer.Deserialize(json, SharedFileJson.Default.WorkspaceDocument);
        }
        catch (JsonException)
        {
            return null;
        }
        if (document is null || document.Schema != SchemaName || document.Version is < 1 or > CurrentVersion)
            return null;
        var taken = existingIds.ToList();
        var result = new List<Workspace>();
        foreach (var raw in document.Workspaces ?? [])
        {
            if (raw?.Normalize() is not { } workspace)
                continue;
            var unique = workspace with { Id = taken.Contains(workspace.Id) ? Workspace.NewId(workspace.Name, taken) : workspace.Id };
            taken.Add(unique.Id);
            result.Add(unique);
        }
        return result;
    }
}

/// <summary>Command ids shared by the palette, workspaces and plugins.</summary>
public static class PaletteIds
{
    public const string PluginPrefix = "plugin:";

    /// <summary>
    /// <c>helios.something</c> for built-in commands, or <c>plugin:&lt;plugin id&gt;/&lt;command id&gt;</c>, using the
    /// same id rules as Helios Core (lowercase letters, digits, '.', '_' and '-').
    /// </summary>
    public static bool IsValid(string? id)
    {
        if (string.IsNullOrEmpty(id) || id.Length > 140)
            return false;
        if (!id.StartsWith(PluginPrefix, StringComparison.Ordinal))
            return id.StartsWith("helios.", StringComparison.Ordinal) && IsPart(id);
        string rest = id[PluginPrefix.Length..];
        int slash = rest.IndexOf('/');
        return slash > 0 && IsPart(rest[..slash]) && IsPart(rest[(slash + 1)..]);
    }

    public static string Plugin(string plugin, string command) => $"{PluginPrefix}{plugin}/{command}";

    public static bool TryParsePlugin(string id, out string plugin, out string command)
    {
        plugin = command = string.Empty;
        if (!IsValid(id) || !id.StartsWith(PluginPrefix, StringComparison.Ordinal))
            return false;
        string rest = id[PluginPrefix.Length..];
        int slash = rest.IndexOf('/');
        (plugin, command) = (rest[..slash], rest[(slash + 1)..]);
        return true;
    }

    private static bool IsPart(string part) =>
        part.Length is > 0 and <= 64 && part[0] is >= 'a' and <= 'z' or >= '0' and <= '9'
        && part.All(c => c is >= 'a' and <= 'z' or >= '0' and <= '9' or '.' or '_' or '-');
}
