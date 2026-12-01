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

/// <summary>
/// Geometry for the app-switcher ring: icons sit on a circle, the selected one at the top, and the ring turns to bring
/// the next selection up. The same curves drive the compositor expressions, so they are tested here.
/// </summary>
public static class RingLayout
{
    /// <summary>Fewer apps than this sit on an arc at a fixed spacing instead of being spread round the whole circle.</summary>
    public const int FullCircleCount = 5;

    /// <summary>Selected icons grow to this scale; the farthest ones shrink to <see cref="MinScale"/>.</summary>
    public const float MaxScale = 1.3f;
    public const float MinScale = .78f;
    public const float MinOpacity = .45f;

    /// <summary>How sharply emphasis falls off with distance from the top of the ring.</summary>
    public const float Falloff = 6;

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
    /// Fits the ring on screen (from a 7-inch handheld to a TV), keeps icons from touching when many apps are open, and
    /// sizes the live preview to sit inside the ring.
    /// </summary>
    public static RingMetrics Measure(double width, double height, int count)
    {
        float shortest = (float)Math.Max(320, Math.Min(width, height));
        float icon = Math.Clamp(shortest * .11f, 64, 104);
        float radius = Math.Clamp((shortest * .84f - icon * MaxScale) / 2, 140, 360);
        int slots = Math.Max(count, FullCircleCount);
        float spacing = 2 * MathF.PI * radius / slots;
        icon = Math.Max(44, Math.Min(icon, spacing / 1.3f));
        // A 16:9 rectangle whose half-diagonal clears the icons: half-diagonal = width / 2 * 1.1474.
        float clear = radius - icon * MaxScale * .62f;
        float previewWidth = Math.Max(0, 2 * clear / 1.1474f * .94f);
        return new RingMetrics(radius, icon, previewWidth, previewWidth * 9 / 16);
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
