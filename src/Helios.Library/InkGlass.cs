using System.Globalization;

namespace Helios.Library;

/// <summary>An ARGB color, as the compositor and XAML take it. Parsed from theme.json's <c>#RRGGBB</c> / <c>#RRGGBBAA</c>.</summary>
public readonly record struct GlassColor(byte A, byte R, byte G, byte B)
{
    public static GlassColor Transparent { get; } = new(0, 0, 0, 0);

    /// <summary>A theme.json token; <paramref name="alpha"/> replaces the token's own alpha when given.</summary>
    public static GlassColor From(string token, byte? alpha = null)
    {
        var (r, g, b) = BlueSpaceTokens.Rgb(token);
        byte a = alpha ?? (token.Length == 9
            ? byte.Parse(token.AsSpan(7, 2), NumberStyles.HexNumber, CultureInfo.InvariantCulture)
            : (byte)0xFF);
        return new GlassColor(a, r, g, b);
    }

    public static GlassColor Rgb((byte R, byte G, byte B) rgb, byte alpha = 0xFF) => new(alpha, rgb.R, rgb.G, rgb.B);

    public GlassColor WithAlpha(byte alpha) => this with { A = alpha };

    public bool SameHue(GlassColor other) => R == other.R && G == other.G && B == other.B;

    /// <summary>This color laid over an opaque <paramref name="background"/>: what the eye sees.</summary>
    public GlassColor Over(GlassColor background)
    {
        static byte Mix(byte top, byte bottom, byte alpha) => (byte)Math.Round((top * alpha + bottom * (255 - alpha)) / 255.0);
        return new GlassColor(0xFF, Mix(R, background.R, A), Mix(G, background.G, A), Mix(B, background.B, A));
    }

    /// <summary>WCAG 2 relative luminance of the color's RGB.</summary>
    public double Luminance
    {
        get
        {
            static double Channel(byte value)
            {
                double c = value / 255.0;
                return c <= .04045 ? c / 12.92 : Math.Pow((c + .055) / 1.055, 2.4);
            }
            return .2126 * Channel(R) + .7152 * Channel(G) + .0722 * Channel(B);
        }
    }

    /// <summary>WCAG 2 contrast ratio between two opaque colors (1–21).</summary>
    public static double Contrast(GlassColor a, GlassColor b)
    {
        double light = Math.Max(a.Luminance, b.Luminance), dark = Math.Min(a.Luminance, b.Luminance);
        return (light + .05) / (dark + .05);
    }
}

/// <summary>A Windows contrast theme's colors (Settings › Accessibility › Contrast themes).</summary>
public readonly record struct ContrastColors(
    GlassColor Window, GlassColor WindowText, GlassColor Highlight, GlassColor HighlightText, GlassColor GrayText);

/// <summary>
/// The Ink Glass material of the app switcher, resolved once per opening: every color the ring, the frames, the preview
/// frame and the caption pill paint with. Nothing here is a GPU object; the switcher recolors the brushes it built once.
/// </summary>
/// <param name="PlateLit">The glass plate where the light falls (upper left).</param>
/// <param name="PlateBody">The plate's body.</param>
/// <param name="PlateEdge">The plate's far edge, deepest.</param>
/// <param name="ReflexLit">The thin edge reflex where the light strikes the rim.</param>
/// <param name="ReflexBody">The reflex along the rest of the rim.</param>
/// <param name="ReflexFade">The rim in shadow.</param>
/// <param name="HaloRest">The accent halo behind the focus slot at rest: zero, the accent never glows constantly.</param>
/// <param name="HaloStep">The halo's brief flash when the selection steps; zero without glow.</param>
/// <param name="Opaque">Transparency effects or a contrast theme ask for solid surfaces.</param>
public sealed record SwitcherSurface(
    GlassColor PlateLit,
    GlassColor PlateBody,
    GlassColor PlateEdge,
    GlassColor ReflexLit,
    GlassColor ReflexBody,
    GlassColor ReflexFade,
    GlassColor Hub,
    GlassColor Track,
    GlassColor Detent,
    GlassColor DetentTrack,
    GlassColor Halo,
    float HaloRest,
    float HaloStep,
    GlassColor Shadow,
    bool CastsShadow,
    GlassColor ChipRest,
    GlassColor ChipFocused,
    GlassColor ChipEdge,
    GlassColor ChipEdgeHover,
    GlassColor ChipEdgeFocused,
    GlassColor Text,
    GlassColor TextSecondary,
    GlassColor CaptionFill,
    GlassColor CaptionEdgeLit,
    GlassColor CaptionEdge,
    GlassColor FrameFill,
    GlassColor FrameEdge,
    GlassColor Scrim,
    bool Opaque);

/// <summary>
/// Ink Glass: the launcher's one glass material. A matte, nearly black base; warm-white type; a thin edge reflex lit
/// from the upper left; a short contact shadow; the accent only on focus and the active state. Popovers (the switcher,
/// the command palette, Control Center) sit a level above the matte dock and bar. Built from <see cref="DesktopPalette"/>
/// (theme.json's surfaces), so Ink and Blue Space share the rules and differ only in color. The GPUI shell follows the
/// same rules in <c>native/shell/helios-gpui-shell/src/theme.rs</c> (<c>elevated_fill</c>, <c>edge_reflex</c>).
/// </summary>
public static class InkGlass
{
    /// <summary>The upper-left light: the reflex is brightest here and fades along the rim.</summary>
    public const float LightAngleDegrees = 135;

    /// <summary>
    /// The switcher's surface for <paramref name="palette"/> and <paramref name="accent"/>. <paramref name="glass"/> is the
    /// graphics profile's glass (Transparency effects on, not Performance); <paramref name="glow"/> its ring glow
    /// (Animation effects on, not Performance); <paramref name="shadows"/> whether surfaces cast shadows. A
    /// <paramref name="contrast"/> theme replaces everything with its opaque system colors.
    /// </summary>
    public static SwitcherSurface Switcher(DesktopPalette palette, GlassColor accent, bool glass, bool glow, bool shadows,
        ContrastColors? contrast = null)
    {
        if (contrast is { } c)
            return HighContrast(c);

        accent = accent.WithAlpha(0xFF);
        // Transparency effects off: the same colors, solid. Nothing shows through, nothing is lost.
        byte Fill(byte translucent) => glass ? translucent : (byte)0xFF;
        var elevated = GlassColor.From(palette.GlassElevated);
        var baseGlass = GlassColor.From(palette.GlassBase);
        var canvas = GlassColor.From(palette.WallpaperTop);
        var text = GlassColor.From(palette.TextPrimary, 0xFF);
        var hairline = GlassColor.From(palette.Hairline);
        var hairlineHover = GlassColor.From(palette.HairlineHover);
        byte light = Math.Min(GlassColor.From(palette.Catchlight).A, (byte)0x3D);
        return new SwitcherSurface(
            PlateLit: elevated.WithAlpha(Fill(0xEE)),
            PlateBody: baseGlass.WithAlpha(Fill(0xE8)),
            PlateEdge: canvas.WithAlpha(Fill(0xE2)),
            // The reflex takes the type's warm white: bone on Ink, ice on Blue Space. Never the accent.
            ReflexLit: text.WithAlpha(light),
            ReflexBody: hairline.WithAlpha((byte)(light * .45)),
            ReflexFade: hairline.WithAlpha((byte)(light * .16)),
            Hub: GlassColor.From(palette.Divider).WithAlpha(0x1E),
            Track: hairline.WithAlpha(0x26),
            Detent: accent.WithAlpha(0xE0),
            DetentTrack: accent.WithAlpha(0x5C),
            Halo: accent,
            HaloRest: 0,
            HaloStep: glow ? .18f : 0,
            Shadow: GlassColor.From(palette.Shadow).WithAlpha(0xB4),
            CastsShadow: shadows,
            ChipRest: baseGlass.WithAlpha(Fill(0xCC)),
            ChipFocused: elevated.WithAlpha(Fill(0xF2)),
            ChipEdge: hairline.WithAlpha(0x26),
            ChipEdgeHover: hairlineHover.WithAlpha(0x5C),
            ChipEdgeFocused: accent,
            Text: text,
            TextSecondary: GlassColor.From(palette.TextSecondary, 0xFF),
            CaptionFill: elevated.WithAlpha(Fill(0xF2)),
            CaptionEdgeLit: text.WithAlpha(0x3D),
            CaptionEdge: hairline.WithAlpha(0x14),
            FrameFill: elevated.WithAlpha(Fill(0xE6)),
            FrameEdge: hairline.WithAlpha(0x26),
            Scrim: GlassColor.From(palette.WallpaperBottom).WithAlpha(glass ? (byte)0x8C : (byte)0xE6),
            Opaque: !glass);
    }

    /// <summary>A contrast theme: opaque system colors, solid edges, the highlight for focus, no glow and no shadow.</summary>
    private static SwitcherSurface HighContrast(ContrastColors c)
    {
        var window = c.Window.WithAlpha(0xFF);
        var text = c.WindowText.WithAlpha(0xFF);
        var highlight = c.Highlight.WithAlpha(0xFF);
        var gray = c.GrayText.WithAlpha(0xFF);
        return new SwitcherSurface(
            PlateLit: window, PlateBody: window, PlateEdge: window,
            ReflexLit: text, ReflexBody: text, ReflexFade: text,
            Hub: gray, Track: gray,
            Detent: highlight, DetentTrack: highlight,
            Halo: highlight, HaloRest: 0, HaloStep: 0,
            Shadow: GlassColor.Transparent, CastsShadow: false,
            ChipRest: window, ChipFocused: window,
            ChipEdge: text, ChipEdgeHover: highlight, ChipEdgeFocused: highlight,
            Text: text, TextSecondary: text,
            CaptionFill: window, CaptionEdgeLit: text, CaptionEdge: text,
            FrameFill: window, FrameEdge: text,
            Scrim: window,
            Opaque: true);
    }
}

/// <summary>
/// How the app switcher moves. The ring opens at once and its glass grows from <see cref="PlateFromScale"/> to full
/// size in <see cref="PlateGrowMs"/>; steps retarget the ring's spring mid-flight. The live preview never moves: it
/// appears in its final rectangle and fades in only once the frame stands still.
/// </summary>
public static class SwitcherMotion
{
    public const float PlateFromScale = .94f;
    public const double PlateGrowMs = 120;

    /// <summary>The ring's glass is this visible on the first frame, so input answers immediately.</summary>
    public const float FirstFrameOpacity = .55f;

    /// <summary>After the last step, the selection must rest this long before the live preview is fetched.</summary>
    public const double PreviewSettleMs = 90;

    /// <summary>
    /// How long the live preview waits: until the plate has grown when opening, until the selection has rested after
    /// a step, and not at all with Animation effects off (nothing moves).
    /// </summary>
    public static double LiveRevealDelayMs(bool opening, bool motion) =>
        !motion ? 0 : opening ? PlateGrowMs : PreviewSettleMs;

    /// <summary>
    /// Whether the selected window gets a DWM live preview, or its icon only. The icon is the complete fallback:
    /// Performance (<paramref name="livePreview"/> off), minimized or closed windows and headless inspection show it.
    /// </summary>
    public static bool ShowsLivePreview(bool livePreview, bool minimized, bool showing, bool headless) =>
        livePreview && !minimized && showing && !headless;
}

/// <summary>
/// Lets the switcher's live preview appear only for the opening and selection it was requested for. A timer or an
/// asynchronous load from an earlier opening, or from a selection already stepped past, does nothing.
/// </summary>
public sealed class LivePreviewGate
{
    private int _generation;
    private int _selection = -1;
    private bool _armed;
    private double _openingReadyAtMs;
    private double _selectionReadyAtMs;

    public bool Armed => _armed;

    /// <summary>Sets the plate's deadline once per opening, independently of later selection requests.</summary>
    public void BeginOpening(double readyAtMs) => _openingReadyAtMs = readyAtMs;

    /// <summary>A preview is wanted for <paramref name="selection"/> in opening <paramref name="generation"/>.</summary>
    public void Arm(int generation, int selection) => Arm(generation, selection, 0);

    public void Arm(int generation, int selection, double selectionReadyAtMs)
    {
        _generation = generation;
        _selection = selection;
        _selectionReadyAtMs = selectionReadyAtMs;
        _armed = true;
    }

    public double RemainingDelayMs(double nowMs) =>
        Math.Max(0, Math.Max(_openingReadyAtMs, _selectionReadyAtMs) - nowMs);

    /// <summary>True once, when the request still matches the switcher's current opening and selection.</summary>
    public bool TryFire(int generation, int selection)
    {
        if (!_armed || generation != _generation || selection != _selection)
            return false;
        _armed = false;
        return true;
    }

    /// <summary>The switcher stepped, hid or closed: forget the request.</summary>
    public void Cancel() => _armed = false;
}
