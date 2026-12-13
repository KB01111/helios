namespace Helios.Library;

/// <summary>
/// Rules that make the Work desktop feel like a desktop rather than a console menu: quiet, quick and still. The
/// console (Play, the Games library and controller use) keeps its sounds, tile effects and longer motion.
/// </summary>
public static class DesktopFeel
{
    /// <summary>Logical pixels and initial scale for a single incoming view. Back mirrors forward navigation.</summary>
    public static (float X, float Y, float Scale, int DurationMs) ViewEntrance(TransitionStyle style, bool forward, bool details)
    {
        int sign = forward ? 1 : -1;
        return style switch
        {
            TransitionStyle.Fade => (0, 0, 1, 150),
            TransitionStyle.Slide when details => (0, 10 * sign, 1, 190),
            TransitionStyle.Slide => (12 * sign, 0, 1, 180),
            _ => (0, 5 * sign, 1f - sign * (details ? .012f : .006f), 200),
        };
    }

    /// <summary>Desktop transitions stay between these lengths, in milliseconds, after the motion-speed preference.</summary>
    public const double MinTransitionMs = 120;
    public const double MaxTransitionMs = 220;

    /// <summary>
    /// Menu sounds play in the console experience and whenever a controller is driving. On the Work desktop with a
    /// mouse and keyboard they are off unless the person turned them on for the desktop too.
    /// </summary>
    public static bool MenuSounds(bool workDesktop, bool controllerInput, bool desktopSounds = false) =>
        !workDesktop || controllerInput || desktopSounds;

    /// <summary>
    /// The length of a transition of <paramref name="durationMs"/> at <paramref name="scale"/> (the motion-speed
    /// preference). On the Work desktop it is held to <see cref="MinTransitionMs"/>–<see cref="MaxTransitionMs"/>;
    /// a zero scale (motion off) stays instant everywhere.
    /// </summary>
    public static double TransitionMs(double durationMs, double scale, bool workDesktop)
    {
        double scaled = Math.Max(1, durationMs * scale);
        if (!workDesktop || scale <= 0)
            return scaled;
        return Math.Clamp(scaled, MinTransitionMs, MaxTransitionMs);
    }

    /// <summary>
    /// True when the desktop cannot be seen: a maximized or full-screen window covers the monitor the desktop is on,
    /// or the desktop itself is minimized. Continuous effects (particles, an animated backdrop, live sampling) stop
    /// while this holds, so a game or a maximized editor costs nothing extra on the GPU.
    /// </summary>
    /// <param name="window">The foreground window's rectangle (left, top, right, bottom), or null without one.</param>
    /// <param name="monitor">The full bounds of the desktop's monitor.</param>
    /// <param name="workArea">The monitor's work area (the bounds minus any taskbar).</param>
    public static bool Occluded((int Left, int Top, int Right, int Bottom)? window, bool windowMaximized,
        (int Left, int Top, int Right, int Bottom) monitor, (int Left, int Top, int Right, int Bottom) workArea,
        bool desktopMinimized)
    {
        if (desktopMinimized)
            return true;
        if (window is not { } w || w.Right <= w.Left || w.Bottom <= w.Top)
            return false;
        bool fullScreen = w.Left <= monitor.Left && w.Top <= monitor.Top && w.Right >= monitor.Right && w.Bottom >= monitor.Bottom;
        bool fillsWorkArea = w.Left <= workArea.Left && w.Top <= workArea.Top && w.Right >= workArea.Right && w.Bottom >= workArea.Bottom;
        return fullScreen || (windowMaximized && fillsWorkArea);
    }
}
