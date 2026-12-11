namespace Helios.Library;

/// <summary>
/// The desktop theme presets as the WinUI hub paints them: Ink (the default) and Blue Space. The preset is the
/// <c>name</c> in <c>theme.json</c>; native/crates/helios-theme owns the full token set, and
/// <c>sdk/schemas/helios-theme.schema.json</c> documents Ink as the defaults and Blue Space under <c>x-presets</c>.
/// <c>DesktopPaletteTests</c> checks both presets here, and App.xaml's dark brushes (Ink), against that schema.
/// Colors are <c>#RRGGBB</c> or <c>#RRGGBBAA</c>, as in theme.json.
/// </summary>
/// <param name="GlassLifted">A hovered widget's glass: Layer 1 lifted a shade (the hub's own token).</param>
/// <param name="Ambient">The still aurora pools and particles on the Work desktop.</param>
public sealed record DesktopPalette(
    string Name,
    string GlassBase,
    string GlassElevated,
    string GlassLifted,
    string TileRest,
    string Hairline,
    string HairlineHover,
    string Divider,
    string Catchlight,
    string Shadow,
    string TextPrimary,
    string TextSecondary,
    string TextBody,
    string WallpaperTop,
    string WallpaperBottom,
    string Nebula,
    IReadOnlyList<(byte R, byte G, byte B)> Ambient)
{
    public const string InkName = "Ink";
    public const string BlueSpaceName = BlueSpaceTokens.ThemeName;

    /// <summary>Matte near-black surfaces, warm bone type and hairlines; the Helios blue only marks state.</summary>
    public static DesktopPalette Ink { get; } = new(
        InkName,
        GlassBase: "#111111DB",
        GlassElevated: "#161616F5",
        GlassLifted: "#1A1A1AE6",
        TileRest: "#1C1C1C80",
        Hairline: "#EDE6D814",
        HairlineHover: "#EDE6D82E",
        Divider: "#EDE6D812",
        Catchlight: "#FFFFFF0A",
        Shadow: "#00000099",
        TextPrimary: "#EDE6D8",
        TextSecondary: "#8E887D",
        TextBody: "#CEC7BA",
        WallpaperTop: "#0C0C0D",
        WallpaperBottom: "#060606",
        Nebula: "#EDE6D809",
        // Dim warm bone, ash and graphite: light without a hue. Ink keeps the blue accent for state only.
        Ambient: [(0x3A, 0x36, 0x30), (0x2C, 0x2A, 0x27), (0x22, 0x22, 0x26)]);

    /// <summary>Obsidian-navy glass with an ice-blue hairline: the original Helios desktop.</summary>
    public static DesktopPalette BlueSpace { get; } = new(
        BlueSpaceName,
        BlueSpaceTokens.GlassBase,
        BlueSpaceTokens.GlassElevated,
        GlassLifted: "#101A30B8",
        TileRest: "#0F19306B",
        BlueSpaceTokens.Hairline,
        BlueSpaceTokens.HairlineHover,
        BlueSpaceTokens.Divider,
        BlueSpaceTokens.Catchlight,
        BlueSpaceTokens.Shadow,
        BlueSpaceTokens.TextPrimary,
        BlueSpaceTokens.TextSecondary,
        BlueSpaceTokens.TextBody,
        BlueSpaceTokens.WallpaperTop,
        BlueSpaceTokens.WallpaperBottom,
        BlueSpaceTokens.Nebula,
        BlueSpaceTokens.AmbientPalette);

    /// <summary>Every preset, in the order a picker lists them.</summary>
    public static IReadOnlyList<DesktopPalette> Presets { get; } = [Ink, BlueSpace];

    /// <summary>
    /// The preset theme.json names. Blue Space by name (case and surrounding space ignored); anything else, including
    /// a missing file or a custom name, paints with Ink's surfaces, as the shell does.
    /// </summary>
    public static DesktopPalette For(string? name) =>
        string.Equals(name?.Trim(), BlueSpaceName, StringComparison.OrdinalIgnoreCase) ? BlueSpace : Ink;

    /// <summary>The palette the hub is painting with now. Set by the hub when theme.json loads or changes.</summary>
    public static DesktopPalette Current { get; set; } = Ink;

    /// <summary>
    /// The colors the ambient light and particles take. Artwork color extraction stays local to media and game
    /// widgets: on the Work desktop (<paramref name="workDesktop"/>) the screen-wide aurora never takes the art's hues,
    /// only this palette's. In Play and the console Home the art leads, falling back to the accent.
    /// </summary>
    public IReadOnlyList<(byte R, byte G, byte B)> AmbientColors(bool workDesktop,
        IReadOnlyList<(byte R, byte G, byte B)> artColors, string accent)
    {
        if (workDesktop)
            return Ambient;
        if (artColors.Count > 0)
            return artColors;
        return ConsoleTheme.TryParseColor(accent, out var rgb) ? [rgb] : [BlueSpaceTokens.Rgb(BlueSpaceTokens.Accent)];
    }
}
