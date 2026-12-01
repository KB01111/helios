using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using Helios.Library;
using Windows.ApplicationModel;
using Windows.ApplicationModel.Core;
using Windows.Management.Deployment;

namespace Helios_Launcher.Windows;

/// <summary>
/// Finds work apps for the Apps shelf: Start menu shortcuts that match the productivity catalog (T3 Code, editors,
/// terminals, browsers, notes and chat apps), a few Store apps by package family, and File Explorer. Icons come
/// from the shell at 256 px and are cached as PNG files, so later refreshes cost a directory walk.
/// </summary>
internal static class ProductivityLibrary
{
    private const int IconSize = 256;

    internal static async Task<GameScan> ScanAsync(string iconDirectory, CancellationToken cancellation)
    {
        var found = new Dictionary<string, (string Name, string Target)>(StringComparer.Ordinal);
        var (shortcuts, complete) = StartMenuShortcuts();

        foreach (string shortcut in shortcuts)
        {
            cancellation.ThrowIfCancellationRequested();
            string name = Path.GetFileNameWithoutExtension(shortcut);
            if (ProductivityApps.Match(name) is not { } app)
                continue;
            if (!found.TryGetValue(app.Key, out var current) || ProductivityApps.Prefer(name, current.Name))
                found[app.Key] = (name, shortcut);
        }

        try
        {
            var manager = new PackageManager();
            foreach (var (key, family) in ProductivityApps.PackageFamilies)
            {
                if (found.ContainsKey(key))
                    continue;
                cancellation.ThrowIfCancellationRequested();
                foreach (Package package in manager.FindPackagesForUser(string.Empty, family))
                {
                    if (package.IsFramework || package.IsResourcePackage || package.IsBundle)
                        continue;
                    var entry = (await package.GetAppListEntriesAsync().AsTask(cancellation)).FirstOrDefault();
                    if (entry is null || !GameEntry.IsValidTarget(GameSource.App, entry.AppUserModelId))
                        continue;
                    found[key] = (entry.DisplayInfo.DisplayName is { Length: > 0 } display ? display : key, entry.AppUserModelId);
                    break;
                }
            }
        }
        catch (Exception error) when (error is COMException or IOException or UnauthorizedAccessException)
        {
            complete = false;
        }

        // A PATH lookup is always conclusive, even when the shortcut scan above was not. Tools that are gone are reported
        // as unavailable outright: an incomplete scan keeps everything it does not mention, which would leave a removed
        // tool on the shelf to fail at launch.
        var missingTools = new List<GameEntry>();
        foreach (var (key, name, command) in ProductivityApps.TerminalTools)
        {
            cancellation.ThrowIfCancellationRequested();
            if (found.ContainsKey(key))
                continue;
            if (TerminalToolLaunch.FindCommand(command) is not null)
                found[key] = (name, ProductivityApps.TerminalTarget(command));
            else if (!complete)
                missingTools.Add(new GameEntry(ProductivityApps.IdPrefix + key, name, GameSource.App,
                    ProductivityApps.TerminalTarget(command), IsAvailable: false));
        }

        // File Explorer has no shortcut file on most PCs, but every PC has it.
        string explorer = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe");
        if (!found.ContainsKey("explorer") && File.Exists(explorer))
            found["explorer"] = ("File Explorer", explorer);

        var apps = new List<GameEntry>();
        foreach (var app in ProductivityApps.Catalog)
        {
            if (!found.TryGetValue(app.Key, out var hit))
                continue;
            if (!GameEntry.IsValidTarget(GameSource.App, hit.Target))
                continue; // One odd shortcut must never fail the whole library write.
            string? icon = await IconAsync(hit.Target, iconDirectory, cancellation);
            apps.Add(new GameEntry(ProductivityApps.IdFor(app), hit.Name, GameSource.App, hit.Target, icon));
        }
        apps.AddRange(missingTools);
        return new GameScan(apps, complete);
    }

    /// <summary>Every Start menu shortcut, for adding any app by hand. Titles only; the icon is cached when one is added.</summary>
    internal static IReadOnlyList<GameEntry> ListShortcuts()
    {
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var apps = new List<GameEntry>();
        foreach (string shortcut in StartMenuShortcuts().Files)
        {
            string name = Path.GetFileNameWithoutExtension(shortcut);
            if (name.Contains("uninstall", StringComparison.OrdinalIgnoreCase) || !seen.Add(name)
                || !GameEntry.IsValidTarget(GameSource.App, shortcut))
                continue;
            apps.Add(new GameEntry(UserId(shortcut), name, GameSource.App, shortcut));
        }
        return apps.OrderBy(app => app.Title, StringComparer.CurrentCultureIgnoreCase).ToList();
    }

    /// <summary>An app the player chose (a shortcut, a program or a Store app), with its icon cached.</summary>
    internal static async Task<GameEntry> PrepareUserAppAsync(string title, string target, string iconDirectory)
    {
        string? icon = await IconAsync(target, iconDirectory, CancellationToken.None);
        return new GameEntry(UserId(target), title, GameSource.App, target, icon);
    }

    internal static string UserId(string target) =>
        ProductivityApps.UserIdPrefix + Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(target.ToUpperInvariant())))[..24];

    /// <summary>What the shell draws an app's icon from.</summary>
    internal static string IconSource(string target) =>
        GameEntry.IsPackagedTarget(target) ? @"shell:AppsFolder\" + target
        : ProductivityApps.TerminalCommand(target) is { } command ? TerminalToolLaunch.FindCommand(command) ?? target
        : target;

    private static Task<string?> IconAsync(string target, string directory, CancellationToken cancellation) =>
        ShellIcons.CachePngAsync(IconSource(target), directory, IconSize, cancellation);

    /// <summary>Start menu shortcuts. Complete is false when a folder could not be listed, so saved apps stay available.</summary>
    private static (List<string> Files, bool Complete) StartMenuShortcuts()
    {
        var shortcuts = new List<string>();
        bool complete = true;
        // The player's own Start menu first: per-user installs (T3 Code, VS Code, Cursor) live there.
        foreach (var folder in new[] { Environment.SpecialFolder.StartMenu, Environment.SpecialFolder.CommonStartMenu })
        {
            string root = Path.Combine(Environment.GetFolderPath(folder), "Programs");
            if (!Directory.Exists(root))
                continue;
            IEnumerable<string> files;
            try
            {
                files = Directory.EnumerateFiles(root, "*.lnk", new EnumerationOptions
                {
                    RecurseSubdirectories = true,
                    MaxRecursionDepth = 2,
                    IgnoreInaccessible = true,
                    AttributesToSkip = FileAttributes.System,
                }).ToList();
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                complete = false;
                continue;
            }
            shortcuts.AddRange(files);
        }
        return (shortcuts, complete);
    }
}
