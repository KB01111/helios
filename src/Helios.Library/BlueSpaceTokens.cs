namespace Helios.Library;

/// <summary>
/// The Blue Space design tokens as the WinUI hub uses them. The canonical definition is
/// <c>sdk/schemas/helios-theme.schema.json</c> together with <c>native/crates/helios-theme</c> (whose tests check
/// <c>Theme::default()</c> against the schema); <c>BlueSpaceTokensTests</c> checks these values and App.xaml's brushes
/// against the same schema, so the hub and the GPUI shell cannot drift apart. Colors are <c>#RRGGBB</c> or
/// <c>#RRGGBBAA</c>, as in theme.json; <see cref="ToXaml"/> converts them for XAML's <c>#AARRGGBB</c>.
/// </summary>
public static class BlueSpaceTokens
{
    public const string ThemeName = "Blue Space";

    // ---- Color (theme.json "color") ----

    public const string Accent = "#3B82F6";
    public const string AccentBright = "#60A5FA";
    public const string AccentGlow = "#3B82F647";
    /// <summary>Layer 1 glass: desktop widgets, the top bar and the dock.</summary>
    public const string GlassBase = "#0A1224A8";
    /// <summary>Layer 2 glass: popovers, dock previews, the command palette and Control Center.</summary>
    public const string GlassElevated = "#0E172BEB";
    public const string Hairline = "#C8DCFF1A";
    public const string HairlineHover = "#C8DCFF38";
    public const string Divider = "#C8DCFF14";
    public const string Catchlight = "#DCE8FF1A";
    public const string Shadow = "#01030A8C";
    public const string TextPrimary = "#F1F5F9";
    public const string TextSecondary = "#94A3B8";
    public const string TextBody = "#CBD5E1";
    public const string Good = "#22D3EE";
    public const string Warn = "#F59E0B";
    public const string Bad = "#EF4444";
    public const string Sleep = "#6366F1";
    /// <summary>The deep-space canvas: the wallpaper's upper sky and the darkest surface the hub paints.</summary>
    public const string WallpaperTop = "#070D1C";
    public const string WallpaperBottom = "#03050C";
    public const string Nebula = "#2B4C9B38";

    // ---- Metrics (theme.json "metrics"), logical pixels ----

    public const double WidgetRadius = 14;
    public const double ControlRadius = 8;
    public const double PopoverRadius = 16;
    public const double WidgetCell = 164;
    public const double WidgetGap = 12;
    public const double WidgetPadding = 14;
    public const double TopBarHeight = 32;
    public const double DockHeight = 56;
    public const double BorderWidth = 1;

    // ---- Type (theme.json "font" and "type") ----

    public const string FontUi = "Inter";
    public const string FontMono = "JetBrains Mono";
    public const double TypeBody = 13;
    public const double TypeLabel = 12;
    public const double TypeHeadline = 15;
    public const double TypeClock = 34;

    /// <summary>The canvas color as an RGB triple (the base accent text is checked for contrast against).</summary>
    public static (byte R, byte G, byte B) Canvas { get; } = Rgb(WallpaperTop);

    /// <summary>
    /// The Work desktop's ambient palette: the accent, the nebula blue and the sleep indigo. The aurora and particles
    /// on the Work desktop stay inside Blue Space whatever art or wallpaper is showing.
    /// </summary>
    public static IReadOnlyList<(byte R, byte G, byte B)> AmbientPalette { get; } = [Rgb(Accent), Rgb(Nebula), Rgb(Sleep)];

    /// <summary>"#RRGGBB" or "#RRGGBBAA" to XAML's "#AARRGGBB".</summary>
    public static string ToXaml(string color) => color.Length == 9 ? "#" + color[7..9] + color[1..7] : color;

    public static (byte R, byte G, byte B) Rgb(string color)
    {
        if (!ConsoleTheme.TryParseColor(color.Length == 9 ? color[..7] : color, out var rgb))
            throw new ArgumentException($"{color} is not a #RRGGBB or #RRGGBBAA color.", nameof(color));
        return rgb;
    }

    /// <summary>
    /// The colors the ambient light and particles take. Artwork color extraction stays local to media and game
    /// widgets: on the Work desktop (<paramref name="workDesktop"/>) the screen-wide aurora never takes the art's hues,
    /// only the Blue Space palette. In Play and the console Home the art leads, falling back to the accent.
    /// </summary>
    public static IReadOnlyList<(byte R, byte G, byte B)> AmbientColors(bool workDesktop,
        IReadOnlyList<(byte R, byte G, byte B)> artColors, string accent)
    {
        if (workDesktop)
            return AmbientPalette;
        if (artColors.Count > 0)
            return artColors;
        return ConsoleTheme.TryParseColor(accent, out var rgb) ? [rgb] : [Rgb(Accent)];
    }
}
