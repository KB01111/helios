namespace Helios.Library;

/// <summary>A well-known productivity app that Helios offers on the Apps shelf when it finds it installed.</summary>
/// <param name="Key">Stable identifier, used in the library id (<c>app:&lt;key&gt;</c>).</param>
/// <param name="Names">
/// Start menu shortcut or Store display names. A trailing <c>*</c> also accepts a suffix after a space, such as
/// "T3 Code (Beta)" or "Visual Studio Code - Insiders"; other names must match exactly.
/// </param>
public sealed record CatalogApp(string Key, IReadOnlyList<string> Names);

/// <summary>
/// The apps Helios suggests for working in Xbox mode, in shelf order, and the rules that recognize them among Start
/// menu shortcuts and Store apps. Anything else can still be added by hand.
/// </summary>
public static class ProductivityApps
{
    public const string IdPrefix = "app:";
    public const string UserIdPrefix = "app:user:";
    public const string DefaultCodingAppId = "app:t3code";
    private const string TerminalTargetPrefix = "terminal:";

    public static IReadOnlyList<(string Key, string Name, string Command)> TerminalTools { get; } =
    [
        ("codex-cli", "Codex CLI", "codex"),
        ("claude-code", "Claude Code", "claude"),
        ("opencode-cli", "OpenCode CLI", "opencode"),
        ("gemini-cli", "Gemini CLI", "gemini"),
        ("aider", "Aider", "aider"),
    ];

    private static IReadOnlyList<CatalogApp> CodingCatalog { get; } =
    [
        new("t3code", ["T3 Code*"]),
        new("codex", ["Codex", "OpenAI Codex"]),
        new("claude", ["Claude", "Claude Desktop"]),
        new("cursor", ["Cursor", "Cursor Nightly"]),
        new("opencode", ["OpenCode", "OpenCode Desktop"]),
        new("antigravity", ["Antigravity", "Google Antigravity"]),
        new("windsurf", ["Windsurf*", "Devin"]),
        new("verdent", ["Verdent", "Verdent Deck"]),
        new("zcode", ["ZCode"]),
        new("commandcode", ["Command Code"]),
        new("codeagentswarm", ["CodeAgentSwarm"]),
        new("paseo", ["Paseo"]),
        new("helios-agent-ide", ["Helios Agent IDE"]),
        new("vscode", ["Visual Studio Code*"]),
        new("zed", ["Zed*"]),
        new("visualstudio", ["Visual Studio 2026*", "Visual Studio 2022*", "Visual Studio Insiders", "Visual Studio (2)", "Visual Studio"]),
    ];

    internal static IEnumerable<string> CodingAppKeys =>
        CodingCatalog.Select(app => app.Key).Concat(TerminalTools.Select(tool => tool.Key));

    public static IEnumerable<string> CodingAppIds => CodingAppKeys.Select(key => IdPrefix + key);

    public static string TerminalTarget(string command) => TerminalTargetPrefix + command;

    public static string? TerminalCommand(string target) =>
        target.StartsWith(TerminalTargetPrefix, StringComparison.Ordinal)
            && TerminalTools.Any(tool => TerminalTarget(tool.Command) == target)
            ? target[TerminalTargetPrefix.Length..]
            : null;

    public static IReadOnlyList<GameEntry> InstalledCodingApps(IEnumerable<GameEntry> games)
    {
        var available = games.Where(game => game.IsApp && game.IsAvailable).ToDictionary(game => game.Id, StringComparer.Ordinal);
        return CodingAppIds.Select(id => available.GetValueOrDefault(id)).OfType<GameEntry>().ToArray();
    }

    public static GameEntry? ResolveCodingApp(IReadOnlyList<GameEntry> installed, string? preferredId) =>
        installed.FirstOrDefault(app => app.Id == preferredId)
        ?? installed.FirstOrDefault(app => app.Id == DefaultCodingAppId)
        ?? installed.FirstOrDefault();

    public static IReadOnlyList<CatalogApp> Catalog { get; } =
    [
        .. CodingCatalog,
        .. TerminalTools.Select(tool => new CatalogApp(tool.Key, [tool.Name])),
        new("terminal", ["Terminal", "Windows Terminal*"]),
        new("warp", ["Warp"]),
        new("wezterm", ["WezTerm"]),
        new("explorer", ["File Explorer"]),
        new("edge", ["Microsoft Edge"]),
        new("chrome", ["Google Chrome"]),
        new("firefox", ["Firefox", "Mozilla Firefox"]),
        new("brave", ["Brave"]),
        new("zen", ["Zen"]),
        new("obsidian", ["Obsidian"]),
        new("notion", ["Notion"]),
        new("onenote", ["OneNote*"]),
        new("sublime", ["Sublime Text*"]),
        new("notepadplusplus", ["Notepad++"]),
        new("notepad", ["Notepad"]),
        new("word", ["Word"]),
        new("excel", ["Excel"]),
        new("powerpoint", ["PowerPoint"]),
        new("outlook", ["Outlook*"]),
        new("teams", ["Microsoft Teams*", "Teams"]),
        new("slack", ["Slack"]),
        new("discord", ["Discord"]),
        new("spotify", ["Spotify*"]),
    ];

    /// <summary>
    /// Store packages of catalog apps that have no Start menu shortcut file. Looking these up by family is far cheaper
    /// than listing every installed package on each refresh.
    /// </summary>
    public static IReadOnlyList<(string Key, string Family)> PackageFamilies { get; } =
    [
        ("codex", "OpenAI.Codex_2p2nqsd0c76g0"),
        ("claude", "Claude_pzs8sxrjxfjjc"),
        ("terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe"),
        ("terminal", "Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe"),
        ("notepad", "Microsoft.WindowsNotepad_8wekyb3d8bbwe"),
        ("outlook", "Microsoft.OutlookForWindows_8wekyb3d8bbwe"),
        ("teams", "MSTeams_8wekyb3d8bbwe"),
        ("onenote", "Microsoft.Office.OneNote_8wekyb3d8bbwe"),
        ("spotify", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0"),
    ];

    /// <summary>The catalog entry a shortcut or app name belongs to, or null. Uninstallers and helpers never match.</summary>
    public static CatalogApp? Match(string? name)
    {
        if (string.IsNullOrWhiteSpace(name))
            return null;
        string trimmed = name.Trim();
        if (trimmed.Contains("uninstall", StringComparison.OrdinalIgnoreCase)
            || trimmed.Contains("readme", StringComparison.OrdinalIgnoreCase))
            return null;
        foreach (var app in Catalog)
            foreach (string pattern in app.Names)
                if (Matches(trimmed, pattern))
                    return app;
        return null;
    }

    private static bool Matches(string name, string pattern)
    {
        if (!pattern.EndsWith('*'))
            return name.Equals(pattern, StringComparison.OrdinalIgnoreCase);
        string stem = pattern[..^1];
        return name.Equals(stem, StringComparison.OrdinalIgnoreCase)
            || (name.Length > stem.Length + 1 && name.StartsWith(stem + " ", StringComparison.OrdinalIgnoreCase));
    }

    // Executables of common work apps. Xbox mode shows apps full screen, so covering the monitor alone cannot tell a
    // maximized editor from a borderless game.
    private static readonly HashSet<string> KnownExecutables = new(StringComparer.OrdinalIgnoreCase)
    {
        "code.exe", "code - insiders.exe", "cursor.exe", "windsurf.exe", "zed.exe", "devenv.exe", "rider64.exe", "idea64.exe",
        "windowsterminal.exe", "wt.exe", "warp.exe", "wezterm-gui.exe", "alacritty.exe", "powershell.exe", "pwsh.exe", "cmd.exe",
        "conhost.exe", "openconsole.exe", "msedge.exe", "chrome.exe", "firefox.exe", "brave.exe", "zen.exe", "vivaldi.exe",
        "opera.exe", "arc.exe", "obsidian.exe", "notion.exe", "onenote.exe", "sublime_text.exe", "notepad++.exe", "notepad.exe",
        "winword.exe", "excel.exe", "powerpnt.exe", "outlook.exe", "olk.exe", "ms-teams.exe", "teams.exe", "slack.exe",
        "discord.exe", "spotify.exe", "explorer.exe",
        "devin-desktop.exe", "verdent deck.exe",
    };

    /// <summary>True for a process that is a known work app, by executable name or by a catalog name such as "T3 Code (Beta).exe".</summary>
    public static bool IsKnownProcess(string? processPath)
    {
        if (string.IsNullOrEmpty(processPath))
            return false;
        string file = Path.GetFileName(processPath.Replace('/', '\\'));
        return KnownExecutables.Contains(file) || Match(Path.GetFileNameWithoutExtension(file)) is not null;
    }

    public static string IdFor(CatalogApp app) => IdPrefix + app.Key;

    /// <summary>The shelf position of a catalog app; apps added by hand sort after every suggestion.</summary>
    public static int Rank(string id)
    {
        if (!id.StartsWith(IdPrefix, StringComparison.Ordinal) || id.StartsWith(UserIdPrefix, StringComparison.Ordinal))
            return int.MaxValue;
        string key = id[IdPrefix.Length..];
        for (int index = 0; index < Catalog.Count; index++)
            if (Catalog[index].Key == key)
                return index;
        return int.MaxValue;
    }

    /// <summary>
    /// Picks the better of two shortcuts for the same catalog app: an exact name over a suffixed one ("T3 Code"
    /// before "T3 Code (Beta)"), then the shorter name. Keeps one tile per app when several shortcuts exist.
    /// </summary>
    public static bool Prefer(string candidate, string current)
    {
        bool candidateExact = Catalog.Any(app => app.Names.Any(pattern => !pattern.EndsWith('*') && pattern.Equals(candidate, StringComparison.OrdinalIgnoreCase)));
        bool currentExact = Catalog.Any(app => app.Names.Any(pattern => !pattern.EndsWith('*') && pattern.Equals(current, StringComparison.OrdinalIgnoreCase)));
        if (candidateExact != currentExact)
            return candidateExact;
        return candidate.Length < current.Length;
    }
}
