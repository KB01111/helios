using System.Text.Json;

namespace Helios.Library;

/// <summary>Read-only projection of launcher workspaces and the effective coding app for the GPUI desktop.</summary>
public static class ShellProjectFile
{
    public const string FileName = "shell-projects.json";
    public const string MigrationSetting = "shellProjectPinsImported";

    public static IReadOnlyList<Workspace> ImportLegacyPins(string directory, IReadOnlyList<Workspace> current)
    {
        string path = Path.Combine(directory, "shell-state.json");
        try
        {
            using var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            if (file.Length > 256 * 1024)
                throw new InvalidDataException("shell-state.json exceeds the 256 KiB import limit.");
            using var json = JsonDocument.Parse(file);
            if (json.RootElement.ValueKind != JsonValueKind.Object
                || !json.RootElement.TryGetProperty("pinnedFolders", out var folders)
                || folders.ValueKind != JsonValueKind.Array)
                return current;

            var workspaces = current.ToList();
            var roots = current.Select(workspace => workspace.ProjectRoot).ToHashSet(StringComparer.OrdinalIgnoreCase);
            foreach (var folder in folders.EnumerateArray().Take(12))
            {
                if (folder.ValueKind == JsonValueKind.String
                    && Workspace.NormalizeProjectRoot(folder.GetString()) is { } root && roots.Add(root))
                    workspaces.Add(CreateProject(workspaces, root));
            }
            return workspaces.Count == current.Count ? current : workspaces;
        }
        catch (Exception error) when (error is FileNotFoundException or DirectoryNotFoundException)
        {
            return current;
        }
    }

    public static Workspace CreateProject(IReadOnlyList<Workspace> workspaces, string root, string? displayName = null)
    {
        string name = string.IsNullOrWhiteSpace(displayName) ? FolderName(root) : displayName;
        if (string.IsNullOrWhiteSpace(name))
            name = root;
        return new Workspace(Workspace.NewId(name, workspaces.Select(workspace => workspace.Id)),
            name[..Math.Min(name.Length, Workspace.MaxNameLength)], Workspace.Icons[0], [], ProjectRoot: root);
    }

    private static string FolderName(string root)
    {
        string trimmed = root.TrimEnd('\\', '/');
        if (trimmed.Length == 2 && trimmed[1] == ':')
            return root;
        int separator = trimmed.LastIndexOfAny(['\\', '/']);
        return separator >= 0 ? trimmed[(separator + 1)..] : trimmed;
    }

    /// <summary>
    /// Writes the snapshot. <paramref name="library"/> resolves workspace apps to what the shell launches; without it
    /// (or for an app no longer in the library) a workspace keeps only its folders and sites.
    /// </summary>
    public static void Write(string directory, IReadOnlyList<Workspace> workspaces, GameEntry? codingApp,
        IReadOnlyList<GameEntry>? library = null)
    {
        var target = codingApp?.Target;
        bool packaged = target is not null && GameEntry.IsValidTarget(GameSource.Windows, target);
        bool fileTarget = target is not null && Path.IsPathFullyQualified(target)
            && GameEntry.IsValidTarget(GameSource.App, target);
        bool terminal = target is not null && ProductivityApps.TerminalCommand(target) is not null;
        bool acceptsFolder = terminal || (fileTarget && (target!.EndsWith(".exe", StringComparison.OrdinalIgnoreCase)
            || target.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase)));
        string path = Path.Combine(directory, FileName);
        string temporary = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            using (var file = File.Create(temporary))
            using (var writer = new Utf8JsonWriter(file))
            {
                writer.WriteStartObject();
                writer.WriteStartArray("projects");
                var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach (var workspace in workspaces)
                {
                    if (workspace.ProjectRoot is not { } root || !seen.Add(root))
                        continue;
                    writer.WriteStartObject();
                    writer.WriteString("path", root);
                    writer.WriteString("name", workspace.Name);
                    writer.WriteEndObject();
                }
                writer.WriteEndArray();
                WriteWorkspaces(writer, workspaces, library ?? []);
                if (codingApp is not null && (packaged || fileTarget || terminal))
                {
                    writer.WriteStartObject("codingApp");
                    writer.WriteString("name", codingApp.Title);
                    writer.WriteString("target", packaged ? @"shell:AppsFolder\" + target : target);
                    writer.WriteBoolean("acceptsFolder", acceptsFolder);
                    writer.WriteEndObject();
                }
                writer.WriteEndObject();
            }
            File.Move(temporary, path, overwrite: true);
        }
        finally
        {
            File.Delete(temporary);
        }
    }
    /// <summary>
    /// The workspaces that are not projects, as the desktops in the shell's dock: each item with its title, what it
    /// matches among the shell's apps (<c>target</c>) and what the shell opens (<c>launch</c>). Commands are left out
    /// (they run in the hub's palette), but the plugins they belong to are listed: the shell shows those plugins'
    /// workspace widgets on the workspace's desktop.
    /// </summary>
    private static void WriteWorkspaces(Utf8JsonWriter writer, IReadOnlyList<Workspace> workspaces, IReadOnlyList<GameEntry> library)
    {
        var byId = new Dictionary<string, GameEntry>(StringComparer.Ordinal);
        foreach (var game in library)
            byId.TryAdd(game.Id, game);
        writer.WriteStartArray("workspaces");
        foreach (var workspace in workspaces)
        {
            if (workspace.ProjectRoot is not null)
                continue;
            writer.WriteStartObject();
            writer.WriteString("id", workspace.Id);
            writer.WriteString("name", workspace.Name);
            writer.WriteStartArray("items");
            foreach (var item in workspace.Items)
            {
                if (ShellItem(item, byId) is not { } shell)
                    continue;
                writer.WriteStartObject();
                writer.WriteString("kind", shell.Kind);
                writer.WriteString("title", item.Title);
                writer.WriteString("target", shell.Target);
                writer.WriteString("launch", shell.Launch);
                writer.WriteEndObject();
            }
            writer.WriteEndArray();
            writer.WriteStartArray("plugins");
            var plugins = new HashSet<string>(StringComparer.Ordinal);
            foreach (var item in workspace.Items)
            {
                if (item.Kind == WorkspaceItemKind.Command && PaletteIds.TryParsePlugin(item.Target, out string plugin, out _)
                    && plugins.Add(plugin))
                    writer.WriteStringValue(plugin);
            }
            writer.WriteEndArray();
            writer.WriteEndObject();
        }
        writer.WriteEndArray();
    }

    private static (string Kind, string Target, string Launch)? ShellItem(WorkspaceItem item, Dictionary<string, GameEntry> library)
    {
        switch (item.Kind)
        {
            case WorkspaceItemKind.Folder:
                return ("folder", item.Target, item.Target);
            case WorkspaceItemKind.Website:
                return ("website", item.Target, item.Target);
            // Terminal tools (`terminal:codex`) run inside a terminal, which only the hub knows how to start: the shell
            // would hand the token to the shell as a file name. They stay in the hub.
            case WorkspaceItemKind.App when library.GetValueOrDefault(item.Target) is { IsAvailable: true } game
                && GameEntry.IsValidTarget(game.Source, game.Target)
                && ProductivityApps.TerminalCommand(game.Target) is null:
                string launch = game.Source switch
                {
                    GameSource.Steam => $"steam://rungameid/{game.Target}",
                    GameSource.Windows => @"shell:AppsFolder\" + game.Target,
                    GameSource.App when GameEntry.IsPackagedTarget(game.Target) => @"shell:AppsFolder\" + game.Target,
                    _ => game.Target,
                };
                return ("app", game.Target, launch);
            default:
                return null;
        }
    }
}
