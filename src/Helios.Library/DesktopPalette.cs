namespace Helios.Library;

/// <summary>
/// The desktop theme presets as the WinUI hub paints them: PixelPerch (the default), Ink and Blue Space. The preset is
/// the <c>name</c> in <c>theme.json</c>; native/crates/helios-theme owns the full token set, and
/// <c>sdk/schemas/helios-theme.schema.json</c> documents PixelPerch as the defaults and the others under
/// <c>x-presets</c>. <c>DesktopPaletteTests</c> checks every preset here, and App.xaml's dark brushes (PixelPerch),
/// against that schema.
/// Colors are <c>#RRGGBB</c> or <c>#RRGGBBAA</c>, as in theme.json.
/// </summary>
/// <param name="GlassLifted">A hovered widget's glass: Layer 1 lifted a shade (the hub's own token).</param>
/// <param name="Ambient">The still aurora pools and particles on the Work desktop.</param>
public sealed record DesktopPalette(
    string Name,
    string SurfaceMatte,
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
    public const string PixelPerchName = "PixelPerch";
    public const string InkName = "Ink";
    public const string BlueSpaceName = BlueSpaceTokens.ThemeName;

    /// <summary>
    /// Liquid glass, as PixelPerch's island in the top bar: a see-through graphite tint with a bright specular rim and
    /// white hairlines, white type, and PixelPerch's cyan for state.
    /// </summary>
    public static DesktopPalette PixelPerch { get; } = new(
        PixelPerchName,
        SurfaceMatte: "#1C1D21",
        GlassBase: "#1C1C1E8C",
        GlassElevated: "#1C1C1EE6",
        GlassLifted: "#2A2A2EA6",
        TileRest: "#2C2C3080",
        Hairline: "#FFFFFF1F",
        HairlineHover: "#FFFFFF3D",
        Divider: "#FFFFFF14",
        Catchlight: "#FFFFFF40",
        Shadow: "#00000080",
        TextPrimary: "#FFFFFF",
        TextSecondary: "#A1A1A8",
        TextBody: "#E5E5EA",
        WallpaperTop: "#15171C",
        WallpaperBottom: "#07080A",
        Nebula: "#2BE4EA14",
        // A deep cyan, graphite and ink: PixelPerch's accent kept dim, so the glass stays the subject.
        Ambient: [(0x1E, 0x50, 0x56), (0x2A, 0x2C, 0x34), (0x1C, 0x1D, 0x22)]);

    /// <summary>Matte near-black surfaces, warm bone type and hairlines; the Helios blue only marks state.</summary>
    public static DesktopPalette Ink { get; } = new(
        InkName,
        SurfaceMatte: "#191817",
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
        SurfaceMatte: "#141C2A",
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
    public static IReadOnlyList<DesktopPalette> Presets { get; } = [PixelPerch, Ink, BlueSpace];

    /// <summary>
    /// The preset theme.json names, by name (case and surrounding space ignored); anything else, including a missing
    /// file or a custom name, paints with PixelPerch's surfaces, as the shell does.
    /// </summary>
    public static DesktopPalette For(string? name) =>
        Presets.FirstOrDefault(preset => string.Equals(name?.Trim(), preset.Name, StringComparison.OrdinalIgnoreCase)) ?? PixelPerch;

    /// <summary>The palette the hub is painting with now. Set by the hub when theme.json loads or changes.</summary>
    public static DesktopPalette Current { get; set; } = PixelPerch;

    public string MatteHover => ShellThemeFile.Lighten(BlueSpaceTokens.Rgb(SurfaceMatte), 0.04);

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
