namespace Helios.Library;

/// <summary>What Windows reports about a top-level window: enough to decide whether it belongs in the app switcher.</summary>
/// <param name="Visible">IsWindowVisible.</param>
/// <param name="Cloaked">DWM cloaks suspended Store apps and windows on other virtual desktops.</param>
/// <param name="OwnsAltTabSlot">
/// The window is the one Alt+Tab would show for its owner chain (the root owner's last visible active popup).
/// </param>
/// <param name="ToolWindow">WS_EX_TOOLWINDOW.</param>
/// <param name="AppWindow">WS_EX_APPWINDOW, which forces a taskbar and Alt+Tab entry.</param>
/// <param name="NoActivate">WS_EX_NOACTIVATE.</param>
public readonly record struct WindowFacts(
    bool Visible,
    bool Cloaked,
    bool OwnsAltTabSlot,
    bool ToolWindow,
    bool AppWindow,
    bool NoActivate,
    string? Title,
    string? ClassName);

/// <summary>The Alt+Tab rules Helios's app switcher follows, so it lists the same windows Windows would.</summary>
public static class SwitcherPolicy
{
    public const string SettingKey = "switcher";

    /// <summary>More than this many windows would crowd the ring; the most recently used ones are shown.</summary>
    public const int MaxItems = 12;

    // The desktop, the taskbars and shell hosts are windows too, but never something to switch to.
    private static readonly HashSet<string> ShellClasses = new(StringComparer.Ordinal)
    {
        "Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Windows.UI.Core.CoreWindow",
        "ForegroundStaging", "MultitaskingViewFrame", "XamlExplorerHostIslandWindow", "TopLevelWindowForOverflowXamlIsland",
    };

    public static bool IsCandidate(WindowFacts window)
    {
        if (!window.Visible || window.Cloaked || !window.OwnsAltTabSlot)
            return false;
        if (string.IsNullOrWhiteSpace(window.Title))
            return false;
        if (window.ClassName is { } name && ShellClasses.Contains(name))
            return false;
        return window.AppWindow || !(window.ToolWindow || window.NoActivate);
    }

    /// <summary>
    /// Which entry the switcher selects when it opens. Like Alt+Tab, the window behind the one in front, so a quick
    /// open-and-release flips between the two most recent apps.
    /// </summary>
    public static int InitialSelection(int count, bool frontIsListed) => count <= 1 ? 0 : frontIsListed ? 1 : 0;

    /// <summary>The settings description, which also states the controller and keyboard paths.</summary>
    public static string Describe(bool enabled) => enabled
        ? "In Xbox mode, Alt+Tab opens the Helios app switcher. Double-press the Xbox button anywhere, or press it once over a desktop app, to open it with a controller."
        : "Alt+Tab keeps the Windows switcher. Double-press the Xbox button to open the Helios app switcher with a controller.";
}

/// <summary>The ring's size on a screen.</summary>
/// <param name="Radius">Distance from the center to each icon's center.</param>
/// <param name="IconSize">Icon tile edge at rest, before the selection swell.</param>
/// <param name="PreviewWidth">The live window preview in the middle of the ring.</param>
/// <param name="PreviewHeight">The preview's height, 16:9.</param>
public readonly record struct RingMetrics(float Radius, float IconSize, float PreviewWidth, float PreviewHeight);

/// <summary>The compact floating ring window's geometry in logical DIPs.</summary>
/// <param name="WindowWidth">Total floating window width, including outer padding for glow and commit zoom.</param>
/// <param name="WindowHeight">Total floating window height, wheel plus floating caption pill.</param>
/// <param name="WheelCenterX">Horizontal center of the radial wheel within the floating window.</param>
/// <param name="WheelCenterY">Vertical center of the radial wheel within the floating window.</param>
/// <param name="PlateRadius">Radius of the translucent radial glass disc behind the wheel.</param>
/// <param name="CaptionTop">Top edge of the floating caption pill tucked below the wheel plate.</param>
/// <param name="CaptionHeight">Height of the floating caption pill.</param>
/// <param name="Ring">Underlying ring radius, rest icon size, and live preview dimensions.</param>
public readonly record struct RingWindowMetrics(
    double WindowWidth,
    double WindowHeight,
    double WheelCenterX,
    double WheelCenterY,
    double PlateRadius,
    double CaptionTop,
    double CaptionHeight,
    RingMetrics Ring);

/// <summary>An axis-aligned rectangle in physical screen pixels.</summary>
public readonly record struct PixelRect(int X, int Y, int Width, int Height);

/// <summary>A point in physical screen pixels.</summary>
public readonly record struct PixelPoint(int X, int Y);

/// <summary>
/// Geometry for the app-switcher ring: icons sit on a circle, the selected one at the top, and the ring turns to bring
/// the next selection up. The same curves drive the compositor expressions, so they are tested here.
/// </summary>
public static class RingLayout
{
    /// <summary>Fewer apps than this sit on an arc at a fixed spacing instead of being spread round the whole circle.</summary>
    public const int FullCircleCount = 5;

    /// <summary>Selected icons grow to this scale; the farthest ones shrink to <see cref="MinScale"/>.</summary>
    public const float MaxScale = 1.28f;
    public const float MinScale = .80f;
    public const float MinOpacity = .50f;

    /// <summary>How sharply emphasis falls off with distance from the top of the ring.</summary>
    public const float Falloff = 6;

    // 16:9 half-diagonal factor: sqrt(1 + (9/16)^2).
    private const float PreviewDiagonalFactor = 1.1474f;
    private const double PlateMarginDip = 14.0;
    private const double PlateOuterPadDip = 26.0;
    private const double CaptionGapDip = 12.0;
    private const double CaptionPillHeightDip = 62.0;
    private const double BottomPadDip = 18.0;
    private const double MinWindowWidthDip = 360.0;

    /// <summary>Gap kept between the floating window and its work-area edge (see <see cref="SwitcherPlacement"/>).</summary>
    public const int EdgeMarginDip = 16;

    public static bool IsFullCircle(int count) => count >= FullCircleCount;

    /// <summary>Degrees between neighbors.</summary>
    public static float Step(int count) => count <= 0 ? 0 : 360f / Math.Max(count, FullCircleCount);

    public static int Wrap(int index, int count) => count <= 0 ? 0 : ((index % count) + count) % count;

    /// <summary>
    /// The ring angle that puts <paramref name="index"/> at the top. On a full circle the ring keeps turning the short
    /// way, even across the wrap from last to first, so held input spins smoothly instead of rewinding. On an arc
    /// there is no seam to cross, so it simply turns back.
    /// </summary>
    public static float Target(float current, int index, int count, int direction)
    {
        float angle = Wrap(index, count) * Step(count);
        if (!IsFullCircle(count))
            return angle;
        float turns = (current - angle) / 360f;
        float nearest = angle + 360f * MathF.Round(turns);
        float difference = nearest - current;
        // Exactly opposite: go the way the player pushed.
        if (Math.Abs(Math.Abs(difference) - 180f) < .01f && Math.Sign(difference) != Math.Sign(direction) && direction != 0)
            nearest += direction > 0 ? 360f : -360f;
        return nearest;
    }

    /// <summary>0 to 1 emphasis for an icon <paramref name="degrees"/> away from the top. Mirrors the compositor expression.</summary>
    public static float Emphasis(float degrees)
    {
        float cosine = MathF.Cos(degrees * MathF.PI / 180f);
        return MathF.Pow((cosine + 1) / 2, Falloff);
    }

    public static float ScaleAt(float degrees) => MinScale + (MaxScale - MinScale) * Emphasis(degrees);

    public static float OpacityAt(float degrees) => MinOpacity + (1 - MinOpacity) * Emphasis(degrees);

    /// <summary>
    /// Computes compact, well-proportioned ring geometry for a viewport (from a 7-inch handheld to a 4K display),
    /// keeps icons separated even with 12+ open apps, and fits the 16:9 live preview inside the hub without overlap.
    /// </summary>
    public static RingMetrics Measure(double width, double height, int count)
    {
        float shortest = (float)Math.Max(320, Math.Min(width, height));
        int slots = Math.Max(count, FullCircleCount);

        float baseIcon = Math.Clamp(44f + (shortest - 360f) * .0085f, 44f, 52f);
        float countBonus = Math.Clamp(slots - FullCircleCount, 0, 7) * 2f;
        float screenBonus = Math.Clamp((shortest - 500f) * .01f, 0f, 6f);
        float maxRadiusForViewport = (shortest * .86f - baseIcon * MaxScale) / 2f;
        float radius = Math.Min(Math.Clamp(106f + countBonus + screenBonus, 100f, 126f), Math.Max(90f, maxRadiusForViewport));

        // Neighbouring icons are separated by the chord between their centers, which is shorter than the arc.
        float spacing = 2f * radius * MathF.Sin(MathF.PI / slots);
        float icon = Math.Max(28f, Math.Min(baseIcon, spacing / 1.30f));

        // A 16:9 rectangle whose half-diagonal clears the expanded (MaxScale) icons with breathing room.
        float innerClearance = radius - icon * MaxScale / 2f;
        float previewWidth = Math.Clamp(2f * (innerClearance * .935f) / PreviewDiagonalFactor, 0f, 152f);
        return new RingMetrics(radius, icon, previewWidth, previewWidth * 9f / 16f);
    }

    /// <summary>
    /// Computes the compact floating window bounds, radial glass plate radius, wheel hub center, and floating caption
    /// pill slot in logical DIPs for the given item count and target monitor logical dimensions.
    /// </summary>
    public static RingWindowMetrics WindowLayout(int count, double monitorLogicalWidth, double monitorLogicalHeight)
        => WindowLayout(count, monitorLogicalWidth, monitorLogicalHeight, CaptionPillHeightDip);

    /// <summary>Fits the wheel below the height left after reserving the measured caption and edge margins.</summary>
    public static RingWindowMetrics WindowLayout(int count, double monitorLogicalWidth, double clampLogicalHeight,
        double measuredCaptionHeight)
    {
        var ring = Measure(monitorLogicalWidth, clampLogicalHeight, Math.Max(1, count));
        double outerIconRadius = ring.Radius + ring.IconSize * MaxScale / 2.0;
        double plateRadius = Math.Ceiling(outerIconRadius + PlateMarginDip);

        double heightBudget = Math.Max(1, clampLogicalHeight - 2.0 * EdgeMarginDip);
        double captionHeight = Math.Max(CaptionPillHeightDip, measuredCaptionHeight);
        const double ChromeHeightDip = PlateOuterPadDip + CaptionGapDip + BottomPadDip;
        // Only compress the caption slot and its padding if they cannot fit even with a minimal wheel.
        double chromeFit = Math.Min(1, heightBudget / (ChromeHeightDip + captionHeight + 2));
        captionHeight *= chromeFit;
        double maxPlateRadius = (heightBudget - ChromeHeightDip * chromeFit - captionHeight) / 2;
        if (plateRadius > maxPlateRadius)
        {
            float fit = (float)(maxPlateRadius / plateRadius);
            ring = new RingMetrics(ring.Radius * fit, ring.IconSize * fit, ring.PreviewWidth * fit, ring.PreviewHeight * fit);
            plateRadius = maxPlateRadius;
        }
        double wheelHalf = plateRadius + PlateOuterPadDip * chromeFit;

        double windowWidth = Math.Max(MinWindowWidthDip, Math.Ceiling(wheelHalf * 2.0));
        double wheelCenterX = windowWidth / 2.0;
        double wheelCenterY = wheelHalf;
        double captionTop = wheelCenterY + plateRadius + CaptionGapDip * chromeFit;
        double windowHeight = Math.Min(heightBudget, captionTop + captionHeight + BottomPadDip * chromeFit);

        return new RingWindowMetrics(
            windowWidth,
            windowHeight,
            wheelCenterX,
            wheelCenterY,
            plateRadius,
            captionTop,
            captionHeight,
            ring);
    }
}

/// <summary>
/// Places the compact floating switcher window near the pointer (with the wheel hub directly on the cursor) or
/// centered inside the target monitor's bounds, strictly clamped for multi-monitor and high-DPI setups.
/// </summary>
public static class SwitcherPlacement
{
    public static PixelRect PlaceNearCursor(
        PixelPoint? cursor,
        PixelRect clampBounds,
        double dpiScale,
        RingWindowMetrics layout,
        bool centerInBounds,
        int edgeMarginDip = RingLayout.EdgeMarginDip)
    {
        double scale = double.IsFinite(dpiScale) && dpiScale > 1.0 ? dpiScale : 1.0;
        int width = Math.Max(1, (int)Math.Round(layout.WindowWidth * scale));
        int height = Math.Max(1, (int)Math.Round(layout.WindowHeight * scale));
        int margin = (int)Math.Round(Math.Max(0, edgeMarginDip) * scale);

        int boundsWidth = Math.Max(0, clampBounds.Width);
        int boundsHeight = Math.Max(0, clampBounds.Height);

        int desiredX;
        int desiredY;
        if (centerInBounds || cursor is not { } pointer)
        {
            desiredX = clampBounds.X + (boundsWidth - width) / 2;
            desiredY = clampBounds.Y + (boundsHeight - height) / 2;
        }
        else
        {
            int wheelCenterPxX = (int)Math.Round(layout.WheelCenterX * scale);
            int wheelCenterPxY = (int)Math.Round(layout.WheelCenterY * scale);
            desiredX = pointer.X - wheelCenterPxX;
            desiredY = pointer.Y - wheelCenterPxY;
        }

        int x = ClampAxis(desiredX, clampBounds.X, boundsWidth, width, margin);
        int y = ClampAxis(desiredY, clampBounds.Y, boundsHeight, height, margin);
        return new PixelRect(x, y, width, height);
    }

    private static int ClampAxis(int desired, int boundsStart, int boundsLength, int size, int margin)
    {
        if (boundsLength <= 0)
            return boundsStart;
        int min = boundsStart + margin;
        int max = boundsStart + boundsLength - margin - size;
        if (min <= max)
            return Math.Clamp(desired, min, max);
        return boundsStart + (boundsLength - size) / 2;
    }
}

/// <summary>The frames switcher's size on a screen.</summary>
/// <param name="Width">One frame's width, live preview and caption included.</param>
/// <param name="Height">One frame's height.</param>
/// <param name="Header">The caption strip at the top of each frame (icon and title); the preview fills the rest.</param>
/// <param name="Gap">Space between frames.</param>
public readonly record struct FrameMetrics(float Width, float Height, float Header, float Gap);

/// <summary>
/// Geometry for the frames switcher: open windows as a row of frames, like columns on a scrolling desktop. The row is
/// centered while it fits; once it overflows, it scrolls as little as possible to keep the selection in view with part
/// of the next frame peeking in, so there is always a hint of what lies beyond.
/// </summary>
public static class FrameStripLayout
{
    /// <summary>Frames never shrink below this share of their natural size to fit more of them; the row scrolls instead.</summary>
    public const float MinShrink = .72f;

    /// <summary>Preview aspect ratio (most app windows on a 16:10 or 16:9 screen).</summary>
    public const float PreviewAspect = 16f / 10f;

    public static FrameMetrics Measure(double width, double height, int count)
    {
        count = Math.Max(1, count);
        float frameHeight = Math.Clamp((float)height * .42f, 150, 540);
        float header = Math.Clamp(frameHeight * .11f, 30, 46);
        float frameWidth = (frameHeight - header) * PreviewAspect;
        float gap = Math.Clamp(frameWidth * .055f, 14, 34);
        float available = (float)width * .92f;
        float needed = count * frameWidth + (count - 1) * gap;
        float maxWidth = (float)width * .62f;
        float shrink = Math.Min(maxWidth / frameWidth, needed > available ? Math.Max(MinShrink, available / needed) : 1);
        if (shrink < 1)
        {
            frameWidth *= shrink;
            frameHeight = frameWidth / PreviewAspect + header;
            gap *= shrink;
        }
        return new FrameMetrics(frameWidth, frameHeight, header, gap);
    }

    public static float StripWidth(int count, FrameMetrics metrics) =>
        count <= 0 ? 0 : count * metrics.Width + (count - 1) * metrics.Gap;

    /// <summary>A frame's left edge within the row.</summary>
    public static float FrameX(int index, FrameMetrics metrics) => index * (metrics.Width + metrics.Gap);

    /// <summary>
    /// Where the row's left edge sits in a viewport <paramref name="viewport"/> wide, given where it is now: centered
    /// when it fits, otherwise moved as little as possible to show the selection with a peek of its neighbors.
    /// </summary>
    public static float Scroll(float current, int selected, int count, float viewport, FrameMetrics metrics)
    {
        float strip = StripWidth(count, metrics);
        if (strip <= viewport)
            return (viewport - strip) / 2;
        float edge = Math.Min(metrics.Gap * 2, viewport * .04f);
        float peek = Math.Min(metrics.Gap + metrics.Width * .22f, Math.Max(edge, (viewport - metrics.Width) / 2));
        float left = current + FrameX(Math.Clamp(selected, 0, count - 1), metrics);
        float x = current;
        if (left < peek)
            x += peek - left;
        else if (left + metrics.Width > viewport - peek)
            x -= left + metrics.Width - (viewport - peek);
        return Math.Clamp(x, viewport - strip - edge, edge);
    }
}
