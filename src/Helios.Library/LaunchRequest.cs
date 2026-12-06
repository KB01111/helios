namespace Helios.Library;

public enum LaunchTarget { Home, Library, Settings, Play }

/// <summary>
/// Why Windows started or re-activated Helios. In Xbox mode, Game Bar's Home and Library buttons activate the home
/// app with windows.gaming:///home and windows.gaming:///library (the URIs GameBar.exe and twinui.pcshell.dll use).
/// </summary>
public sealed record LaunchRequest(string Kind, LaunchTarget Target, bool FromGamingShell, bool FromStartupTask)
{
    public const string GamingScheme = "windows.gaming";
    public const string HeliosScheme = "helios-launcher";

    public static LaunchRequest Default { get; } = new("Launch", LaunchTarget.Home, false, false);
    public bool HasDestination { get; private init; }

    /// <summary>
    /// For <see cref="LaunchTarget.Settings"/>: the page the GPUI desktop shell asked for (helios-launcher://settings/sound),
    /// lower-case letters, digits and dashes only, or null for the Settings landing page.
    /// </summary>
    public string? SettingsPage { get; private init; }

    /// <summary>The request the desktop shell's open_settings message maps to.</summary>
    public static LaunchRequest ForSettings(string? page) => new("Shell", LaunchTarget.Settings, false, false)
    {
        HasDestination = true,
        SettingsPage = CleanPage(page),
    };

    private static string? CleanPage(string? page)
    {
        page = page?.Trim('/').ToLowerInvariant();
        return string.IsNullOrEmpty(page) || page.Length > 40 || !page.All(c => char.IsAsciiLetterOrDigit(c) || c == '-')
            ? null : page;
    }

    public static LaunchRequest Parse(string? kind, string? uri)
    {
        kind = string.IsNullOrWhiteSpace(kind) ? "Launch" : kind;
        bool startup = kind == "StartupTask";
        if (kind != "Protocol" || !Uri.TryCreate(uri, UriKind.Absolute, out var parsed))
            return new LaunchRequest(kind, LaunchTarget.Home, false, startup);

        bool gaming = parsed.Scheme.Equals(GamingScheme, StringComparison.OrdinalIgnoreCase);
        if (!gaming && !parsed.Scheme.Equals(HeliosScheme, StringComparison.OrdinalIgnoreCase))
            return new LaunchRequest(kind, LaunchTarget.Home, false, startup);

        // windows.gaming:///library carries the page in the path; helios-launcher://library carries it in the host.
        string page = parsed.Host.Length == 0 ? parsed.AbsolutePath.Trim('/')
            : parsed.AbsolutePath is "" or "/" ? parsed.Host : string.Empty;
        if (page.Equals("library", StringComparison.OrdinalIgnoreCase))
            return new LaunchRequest(kind, LaunchTarget.Library, gaming, startup) { HasDestination = true };
        if (page.Equals("home", StringComparison.OrdinalIgnoreCase))
            return new LaunchRequest(kind, LaunchTarget.Home, gaming, startup) { HasDestination = true };
        if (!gaming && page.Equals("play", StringComparison.OrdinalIgnoreCase))
            return new LaunchRequest(kind, LaunchTarget.Play, false, false) { HasDestination = true };
        // helios-launcher://settings[/page], sent by the desktop shell when no hub is running yet.
        if (!gaming && parsed.Host.Equals("settings", StringComparison.OrdinalIgnoreCase))
            return new LaunchRequest(kind, LaunchTarget.Settings, false, startup)
            {
                HasDestination = true,
                SettingsPage = CleanPage(parsed.AbsolutePath),
            };
        return new LaunchRequest(kind, LaunchTarget.Home, false, startup);
    }

    /// <summary>Short form for activation.log, for example "Protocol:gaming/library".</summary>
    public string Describe() => HasDestination
        ? $"{Kind}:{(FromGamingShell ? "gaming" : "helios")}/{Target.ToString().ToLowerInvariant()}"
        : Kind;
}
