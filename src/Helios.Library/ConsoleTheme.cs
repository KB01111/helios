using System.Globalization;
using System.Text.Json;

namespace Helios.Library;

/// <summary>How the Home screen arranges the focused game and the shelves.</summary>
public enum HomeLayout
{
    /// <summary>Hero over the art, a "Jump back in" shelf and a Favorites shelf.</summary>
    Shelves,
    /// <summary>A tall hero for the focused game with one compact shelf along the bottom.</summary>
    Spotlight,
    /// <summary>Full-strength art, minimal text and a slim carousel: a poster-like view for TVs.</summary>
    Cinema,
    /// <summary>A short header and every game in a wrapping grid.</summary>
    Grid,
}

public enum TileShape { Landscape, Portrait, Square }

public enum CornerStyle { Square, Soft, Round }

public enum BackdropStyle { GameArt, Picture, Solid }

/// <summary>A console-mode appearance. Stored as JSON in the settings table and shareable as a .helios-theme.json file.</summary>
public sealed record ConsoleTheme(
    string Name,
    HomeLayout Layout,
    string Accent,
    TileShape Shape,
    CornerStyle Corners,
    BackdropStyle Backdrop,
    string? Picture = null,
    bool ShowHints = true,
    bool ShowClock = true)
{
    public const string FileExtension = ".helios-theme.json";
    private const int MaxJsonLength = 16 * 1024;

    /// <summary>The Blue Space accent, shared with the GPUI shell's theme.json (<see cref="BlueSpaceTokens.Accent"/>).</summary>
    public const string DefaultAccent = BlueSpaceTokens.Accent;

    /// <summary>The default accent of revision 2, before the hub and the shell shared one accent.</summary>
    public const string Revision2Accent = "#2563EB";

    /// <summary>
    /// Bumped when the default accent changes, so an install that kept an older default moves to the new one once
    /// (<see cref="MigrateAccent"/>). Accents chosen by hand are left alone.
    /// </summary>
    public const int AccentRevision = 3;

    /// <summary>The shell's darkest surface (HeliosBase): the Blue Space canvas. Accent text is checked for contrast against it.</summary>
    public static (byte R, byte G, byte B) BaseSurface => BlueSpaceTokens.Canvas;

    public static ConsoleTheme Default { get; } = new("Midnight", HomeLayout.Shelves, DefaultAccent, TileShape.Landscape, CornerStyle.Round, BackdropStyle.GameArt);

    public static IReadOnlyList<ConsoleTheme> Presets { get; } =
    [
        Default,
        new("Tide", HomeLayout.Spotlight, "#6FD3C4", TileShape.Landscape, CornerStyle.Soft, BackdropStyle.GameArt),
        new("Ember", HomeLayout.Shelves, "#FFB86B", TileShape.Landscape, CornerStyle.Round, BackdropStyle.GameArt),
        new("Marquee", HomeLayout.Cinema, "#F4E4C1", TileShape.Portrait, CornerStyle.Soft, BackdropStyle.GameArt),
        new("Arcade", HomeLayout.Grid, "#FF7A9C", TileShape.Portrait, CornerStyle.Round, BackdropStyle.GameArt),
        new("Slate", HomeLayout.Shelves, "#9DB0FF", TileShape.Square, CornerStyle.Square, BackdropStyle.Solid),
    ];

    public static IReadOnlyList<string> AccentSwatches { get; } =
        [DefaultAccent, "#9DB0FF", "#6FD3C4", "#8BD873", "#F5D25B", "#FFB86B", "#FF7A9C", "#C79BFF", "#F4E4C1"];

    /// <summary>
    /// The one-time move to the current default accent for a theme saved under an older revision. Layout, tiles,
    /// corners and background stay as they were; a preset whose accent changes becomes "Custom".
    /// </summary>
    /// <summary>
    /// The accent move for a theme saved under <paramref name="savedRevision"/> (null when none was saved). Revision 1
    /// predates the blue default, so it adopts it (<see cref="AdoptDefaultAccent"/>). Revision 2 only moves a theme
    /// still wearing that revision's default blue to the shared Blue Space accent; a hand-picked accent stays.
    /// </summary>
    public ConsoleTheme MigrateAccent(int? savedRevision) => savedRevision switch
    {
        >= AccentRevision => this,
        2 when string.Equals(Accent, Revision2Accent, StringComparison.OrdinalIgnoreCase) => this with { Accent = DefaultAccent },
        2 => this,
        _ => AdoptDefaultAccent(),
    };

    public ConsoleTheme AdoptDefaultAccent()
    {
        if (string.Equals(Accent, DefaultAccent, StringComparison.OrdinalIgnoreCase))
            return this;
        bool looksLikeDefault = Layout == Default.Layout && Shape == Default.Shape && Corners == Default.Corners
            && Backdrop == Default.Backdrop;
        return this with { Accent = DefaultAccent, Name = looksLikeDefault ? Default.Name : "Custom" };
    }

    public string ToJson() => JsonSerializer.Serialize(this, SharedFileJson.Default.ConsoleTheme);

    /// <summary>Parses and validates a theme. Returns null for anything malformed or unsafe.</summary>
    public static ConsoleTheme? FromJson(string? json)
    {
        if (string.IsNullOrWhiteSpace(json) || json.Length > MaxJsonLength)
            return null;
        try
        {
            var theme = JsonSerializer.Deserialize(json, SharedFileJson.Default.ConsoleTheme);
            return theme?.Normalize();
        }
        catch (JsonException)
        {
            return null;
        }
    }

    /// <summary>Clamps values from files and older versions to something the UI can always render.</summary>
    public ConsoleTheme? Normalize()
    {
        if (!Enum.IsDefined(Layout) || !Enum.IsDefined(Shape) || !Enum.IsDefined(Corners) || !Enum.IsDefined(Backdrop))
            return null;
        string name = string.IsNullOrWhiteSpace(Name) ? "Custom" : Name.Trim();
        string? picture = IsLocalPicture(Picture) ? Picture : null;
        return this with
        {
            Name = name.Length > 40 ? name[..40] : name,
            Accent = TryParseColor(Accent, out _) ? Accent.ToUpperInvariant() : Default.Accent,
            Picture = picture,
            Backdrop = Backdrop == BackdropStyle.Picture && picture is null ? BackdropStyle.GameArt : Backdrop,
        };
    }

    public static bool TryParseColor(string? value, out (byte R, byte G, byte B) color)
    {
        color = default;
        if (value is not { Length: 7 } || value[0] != '#'
            || !uint.TryParse(value.AsSpan(1), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out uint rgb))
            return false;
        color = ((byte)(rgb >> 16), (byte)(rgb >> 8), (byte)rgb);
        return true;
    }

    /// <summary>True when text on the accent should be dark (WCAG relative luminance above the midpoint).</summary>
    public static bool PrefersDarkText((byte R, byte G, byte B) color) => Luminance(color) > 0.179;

    /// <summary>WCAG contrast ratio between two colors, from 1 to 21.</summary>
    public static double ContrastRatio((byte R, byte G, byte B) first, (byte R, byte G, byte B) second)
    {
        double a = Luminance(first), b = Luminance(second);
        return (Math.Max(a, b) + .05) / (Math.Min(a, b) + .05);
    }

    /// <summary>
    /// Contrast for accent text against the navy base. Above WCAG's 4.5:1 because the text usually sits on translucent
    /// islands and wallpaper that are lighter than the base itself.
    /// </summary>
    public const double ReadableContrast = 6;

    /// <summary>
    /// The accent as small text (labels, headings) on the navy base: blended toward white just enough to reach
    /// <see cref="ReadableContrast"/>, so a deep accent like dark blue keeps its hue and still reads. Light accents come
    /// back unchanged.
    /// </summary>
    public static (byte R, byte G, byte B) ReadableOnBase((byte R, byte G, byte B) accent)
    {
        for (int step = 0; step <= 20; step++)
        {
            double t = step / 20.0;
            var color = (Mix(accent.R, t), Mix(accent.G, t), Mix(accent.B, t));
            if (ContrastRatio(color, BaseSurface) >= ReadableContrast)
                return color;
        }
        return (255, 255, 255);

        static byte Mix(byte value, double t) => (byte)Math.Round(value + (255 - value) * t);
    }

    private static double Luminance((byte R, byte G, byte B) color)
    {
        static double Channel(byte value)
        {
            double c = value / 255.0;
            return c <= 0.03928 ? c / 12.92 : Math.Pow((c + 0.055) / 1.055, 2.4);
        }
        return 0.2126 * Channel(color.R) + 0.7152 * Channel(color.G) + 0.0722 * Channel(color.B);
    }

    private static bool IsLocalPicture(string? path) =>
        path is not null && Path.IsPathFullyQualified(path) && !path.StartsWith(@"\\", StringComparison.Ordinal)
        && Path.GetExtension(path).ToLowerInvariant() is ".jpg" or ".jpeg" or ".png" or ".webp" or ".bmp";
}

/// <summary>Tile sizes in logical pixels for each layout and shape.</summary>
public static class TileMetrics
{
    public static (double Width, double Height) Size(HomeLayout layout, TileShape shape)
    {
        double height = layout switch
        {
            HomeLayout.Spotlight or HomeLayout.Cinema => shape == TileShape.Portrait ? 186 : 128,
            HomeLayout.Grid => shape == TileShape.Portrait ? 240 : 160,
            _ => shape == TileShape.Portrait ? 228 : 169,
        };
        double width = shape switch
        {
            TileShape.Portrait => Math.Round(height * 2 / 3),
            TileShape.Square => height,
            _ => Math.Round(height * 16 / 9),
        };
        return (width, height);
    }

    public static double CornerRadius(CornerStyle corners) => corners switch
    {
        CornerStyle.Square => 2,
        CornerStyle.Soft => 8,
        _ => 14,
    };
}
