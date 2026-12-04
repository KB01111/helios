using System.Globalization;

namespace Helios.Library;

/// <summary>How the clock is drawn on the desktop wallpaper.</summary>
public enum ClockFace
{
    /// <summary>A large time over the date and a greeting.</summary>
    Grand,
    /// <summary>A huge day number with the month across it and the time below, like a printed calendar plate.</summary>
    Stacked,
    /// <summary>A modest time and date, for busy wallpapers.</summary>
    Minimal,
}

/// <summary>How the top bar is drawn (after Ryoku's bar styles).</summary>
public enum BarStyle
{
    /// <summary>Floating islands: navigation, live activities and status each carry their own glass. The default.</summary>
    Islands,
    /// <summary>One continuous monochrome rail across the top of the screen, flat and quiet.</summary>
    Rail,
    /// <summary>Islands, with the time and date lifted into a single island in the middle of the bar.</summary>
    Kairos,
}

/// <summary>Windows power modes (Settings &gt; System &gt; Power), as power-scheme overlays.</summary>
public enum PowerMode { Efficiency, Balanced, Performance }

/// <summary>One day in a month grid.</summary>
public readonly record struct CalendarDay(DateOnly Date, bool InMonth, bool IsToday);

/// <summary>Pure rules for the desktop widgets and the Control Center, so the shell code only draws.</summary>
public static class ShellWidgets
{
    public static string Label(ClockFace face) => face switch
    {
        ClockFace.Stacked => "Stacked date",
        ClockFace.Minimal => "Minimal",
        _ => "Grand",
    };

    public static string Label(BarStyle style) => style switch
    {
        BarStyle.Rail => "Rail",
        BarStyle.Kairos => "Center clock",
        _ => "Islands",
    };

    public static string Label(PowerMode mode) => mode switch
    {
        PowerMode.Efficiency => "Saver",
        PowerMode.Performance => "Performance",
        _ => "Balanced",
    };

    // ---- Calendar ----

    /// <summary>
    /// Six full weeks around <paramref name="today"/>'s month, starting on <paramref name="firstDay"/>, so the grid
    /// never changes height from month to month.
    /// </summary>
    public static IReadOnlyList<CalendarDay> Month(DateOnly today, DayOfWeek firstDay)
    {
        var first = new DateOnly(today.Year, today.Month, 1);
        int lead = ((int)first.DayOfWeek - (int)firstDay + 7) % 7;
        var start = first.AddDays(-lead);
        var days = new CalendarDay[42];
        for (int index = 0; index < days.Length; index++)
        {
            var date = start.AddDays(index);
            days[index] = new CalendarDay(date, date.Month == today.Month, date == today);
        }
        return days;
    }

    /// <summary>Two-letter weekday headings in the culture's order, starting on <paramref name="firstDay"/>.</summary>
    public static IReadOnlyList<string> WeekdayHeadings(DayOfWeek firstDay, CultureInfo culture) =>
        Enumerable.Range(0, 7)
            .Select(offset => culture.DateTimeFormat.GetShortestDayName((DayOfWeek)(((int)firstDay + offset) % 7)))
            .Select(name => name.Length > 2 ? name[..2] : name)
            .ToArray();

    /// <summary>How much of the day has passed, from 0 at midnight to 1.</summary>
    public static double DayProgress(DateTime now) => Math.Clamp(now.TimeOfDay.TotalSeconds / 86400d, 0, 1);

    /// <summary>The line above the desktop clock.</summary>
    public static string Greeting(int hour) => DesktopLayout.Greeting(hour);

    // ---- Night card ----

    /// <summary>The hour the night card assumes you get up, for "sleep now and get …".</summary>
    public const int WakeHour = 7;

    /// <summary>The night card shows from 21:00 until 04:59.</summary>
    public static bool IsNight(DateTime now) => now.Hour >= 21 || now.Hour < 5;

    public static string NightHeadline(DateTime now) => now.Hour >= 21 ? "It's getting late" : "It's past midnight";

    /// <summary>Time from <paramref name="now"/> until the next <paramref name="wakeHour"/>:00.</summary>
    public static TimeSpan UntilWake(DateTime now, int wakeHour = WakeHour)
    {
        var wake = now.Date.AddHours(Math.Clamp(wakeHour, 0, 23));
        if (wake <= now)
            wake = wake.AddDays(1);
        return wake.ToUniversalTime() - now.ToUniversalTime();
    }

    /// <summary>The hour the night card's timeline starts: the evening the card first appears.</summary>
    public const int NightStartHour = 21;

    /// <summary>
    /// How far through the night <paramref name="now"/> is, from 21:00 to the wake hour (0 at 21:00, 1 at wake). The
    /// night card draws it as a timeline whose remainder is the sleep that is left.
    /// </summary>
    public static double NightProgress(DateTime now, int wakeHour = WakeHour)
    {
        var start = now.Date.AddHours(NightStartHour);
        if (now < start)
            start = start.AddDays(-1);
        var wake = start.Date.AddDays(1).AddHours(Math.Clamp(wakeHour, 0, 23));
        double total = (wake - start).TotalMinutes;
        return total <= 0 ? 1 : Math.Clamp((now - start).TotalMinutes / total, 0, 1);
    }

    /// <summary>"7 h 20 min", "45 min": whole minutes, rounded down.</summary>
    public static string Duration(TimeSpan span)
    {
        int minutes = Math.Max(0, (int)span.TotalMinutes);
        return minutes >= 60 ? $"{minutes / 60} h {minutes % 60:00} min" : $"{minutes} min";
    }

    // ---- System monitor ----

    /// <summary>
    /// CPU use between two GetSystemTimes samples, 0 to 100. Kernel time includes idle time, as Windows reports it.
    /// </summary>
    public static double CpuPercent(ulong idle0, ulong kernel0, ulong user0, ulong idle1, ulong kernel1, ulong user1)
    {
        if (idle1 < idle0 || kernel1 < kernel0 || user1 < user0)
            return 0;
        double idle = idle1 - idle0;
        double total = (kernel1 - kernel0) + (user1 - user0);
        return total <= 0 ? 0 : Math.Clamp((total - idle) / total * 100, 0, 100);
    }

    /// <summary>Bytes per second between two counters; a counter that went backwards (an adapter reset) reads as 0.</summary>
    public static double Rate(long before, long after, TimeSpan elapsed) =>
        after < before || elapsed <= TimeSpan.Zero ? 0 : (after - before) / elapsed.TotalSeconds;

    public static string Bytes(double bytes)
    {
        string[] units = ["B", "KB", "MB", "GB", "TB"];
        int unit = 0;
        while (bytes >= 1024 && unit < units.Length - 1)
        {
            bytes /= 1024;
            unit++;
        }
        return unit == 0 ? $"{bytes:0} {units[unit]}" : $"{bytes:0.#} {units[unit]}";
    }

    public static string RateLabel(double bytesPerSecond) => $"{Bytes(bytesPerSecond)}/s";

    public static string Uptime(TimeSpan uptime) => uptime.TotalDays >= 1
        ? $"{(int)uptime.TotalDays} d {uptime.Hours} h"
        : uptime.TotalHours >= 1 ? $"{(int)uptime.TotalHours} h {uptime.Minutes} min" : $"{Math.Max(0, uptime.Minutes)} min";

    // ---- Status glyphs (Segoe Fluent Icons) ----

    public static string VolumeGlyph(double level, bool muted) => muted || level <= 0 ? ""
        : level < .34 ? "" : level < .67 ? "" : "";

    /// <summary>Wi-Fi strength from Windows' 0 to 5 signal bars, or the Ethernet or offline glyph.</summary>
    public static string NetworkGlyph(bool connected, bool wireless, int? bars) => !connected ? ""
        : !wireless ? ""
        : bars switch { <= 1 => "", 2 => "", 3 or 4 => "", _ => "" };

    // ---- Wallpaper-matched accent ----

    /// <summary>
    /// An accent taken from the wallpaper's dominant color, held in a lightness and saturation band that reads on
    /// Helios's dark surfaces and still looks like the wallpaper. Returns "#RRGGBB".
    /// </summary>
    public static string AccentFrom((byte R, byte G, byte B) color)
    {
        var (hue, saturation, lightness) = ToHsl(color);
        saturation = saturation < .08 ? saturation : Math.Clamp(saturation, .45, .85);
        lightness = Math.Clamp(lightness, .62, .74);
        var (r, g, b) = FromHsl(hue, saturation, lightness);
        return $"#{r:X2}{g:X2}{b:X2}";
    }

    private static (double H, double S, double L) ToHsl((byte R, byte G, byte B) color)
    {
        double r = color.R / 255d, g = color.G / 255d, b = color.B / 255d;
        double max = Math.Max(r, Math.Max(g, b)), min = Math.Min(r, Math.Min(g, b));
        double l = (max + min) / 2, d = max - min;
        if (d < 1e-9)
            return (0, 0, l);
        double s = l > .5 ? d / (2 - max - min) : d / (max + min);
        double h = max == r ? (g - b) / d + (g < b ? 6 : 0) : max == g ? (b - r) / d + 2 : (r - g) / d + 4;
        return (h * 60, s, l);
    }

    private static (byte R, byte G, byte B) FromHsl(double h, double s, double l)
    {
        double c = (1 - Math.Abs(2 * l - 1)) * s, x = c * (1 - Math.Abs(h / 60 % 2 - 1)), m = l - c / 2;
        var (r, g, b) = (h % 360) switch
        {
            < 60 => (c, x, 0d),
            < 120 => (x, c, 0d),
            < 180 => (0d, c, x),
            < 240 => (0d, x, c),
            < 300 => (x, 0d, c),
            _ => (c, 0d, x),
        };
        return (Byte(r + m), Byte(g + m), Byte(b + m));

        static byte Byte(double value) => (byte)Math.Round(Math.Clamp(value, 0, 1) * 255);
    }
}

/// <summary>
/// A fixed-length series of readings for a sparkline, oldest first. Not thread-safe: the shell samples on its UI
/// timer.
/// </summary>
public sealed class StatsHistory(int capacity)
{
    private readonly Queue<double> _values = new();

    public int Capacity { get; } = Math.Max(2, capacity);
    public int Count => _values.Count;
    public double Latest { get; private set; }

    public void Add(double value)
    {
        Latest = double.IsFinite(value) ? Math.Max(0, value) : 0;
        _values.Enqueue(Latest);
        while (_values.Count > Capacity)
            _values.Dequeue();
    }

    /// <summary>
    /// Points for a polyline <paramref name="width"/> by <paramref name="height"/>, newest at the right edge. The top
    /// is <paramref name="ceiling"/>, or the largest reading when it is null (for rates), never less than 1.
    /// </summary>
    public IReadOnlyList<(double X, double Y)> Points(double width, double height, double? ceiling = null)
    {
        if (_values.Count == 0)
            return [];
        double top = Math.Max(1e-9, ceiling ?? Math.Max(1, _values.Max()));
        double step = width / (Capacity - 1);
        double start = width - step * (_values.Count - 1);
        return _values.Select((value, index) =>
            (start + step * index, height - Math.Clamp(value / top, 0, 1) * height)).ToArray();
    }
}
