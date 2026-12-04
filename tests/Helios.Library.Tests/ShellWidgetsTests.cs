using System.Globalization;
using Helios.Library;

namespace Helios.Library.Tests;

public sealed class ShellWidgetsTests
{
    [Fact]
    public void Month_IsSixWeeksStartingOnTheCulturesFirstDay()
    {
        var today = new DateOnly(2026, 12, 1); // A Tuesday.
        var monday = ShellWidgets.Month(today, DayOfWeek.Monday);
        Assert.Equal(42, monday.Count);
        Assert.Equal(new DateOnly(2026, 11, 30), monday[0].Date);
        Assert.False(monday[0].InMonth);
        Assert.True(monday[1].IsToday);
        Assert.Equal(31, monday.Count(day => day.InMonth));
        Assert.Single(monday, day => day.IsToday);

        var sunday = ShellWidgets.Month(today, DayOfWeek.Sunday);
        Assert.Equal(new DateOnly(2026, 11, 29), sunday[0].Date);
        Assert.Equal(DayOfWeek.Sunday, sunday[0].Date.DayOfWeek);
    }

    [Fact]
    public void Month_StartingOnTheFirstHasNoLeadingDays()
    {
        var february = ShellWidgets.Month(new DateOnly(2027, 2, 14), DayOfWeek.Monday); // 1 Feb 2027 is a Monday.
        Assert.Equal(new DateOnly(2027, 2, 1), february[0].Date);
        Assert.True(february[0].InMonth);
    }

    [Fact]
    public void WeekdayHeadings_FollowTheFirstDay()
    {
        var headings = ShellWidgets.WeekdayHeadings(DayOfWeek.Monday, CultureInfo.InvariantCulture);
        Assert.Equal(["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"], headings);
    }

    [Fact]
    public void DayProgress_RunsFromMidnightToMidnight()
    {
        Assert.Equal(0, ShellWidgets.DayProgress(new DateTime(2026, 12, 1)));
        Assert.Equal(.5, ShellWidgets.DayProgress(new DateTime(2026, 12, 1, 12, 0, 0)), 3);
    }

    [Fact]
    public void CpuPercent_CountsKernelTimeIncludingIdle()
    {
        // 100 ticks passed: 60 kernel (of which 50 idle) and 40 user, so 50 busy.
        Assert.Equal(50, ShellWidgets.CpuPercent(1000, 2000, 3000, 1050, 2060, 3040), 3);
        Assert.Equal(0, ShellWidgets.CpuPercent(10, 10, 10, 10, 10, 10));
        Assert.Equal(0, ShellWidgets.CpuPercent(10, 10, 10, 5, 10, 10)); // Counters went backwards.
    }

    [Fact]
    public void Rate_IgnoresResetCounters()
    {
        Assert.Equal(512, ShellWidgets.Rate(1024, 2048, TimeSpan.FromSeconds(2)));
        Assert.Equal(0, ShellWidgets.Rate(2048, 1024, TimeSpan.FromSeconds(2)));
        Assert.Equal(0, ShellWidgets.Rate(0, 10, TimeSpan.Zero));
    }

    [Theory]
    [InlineData(512, "512 B")]
    [InlineData(1536, "1.5 KB")]
    [InlineData(5L * 1024 * 1024 * 1024, "5 GB")]
    public void Bytes_UsesBinaryUnits(long bytes, string expected) =>
        Assert.Equal(expected, ShellWidgets.Bytes(bytes).Replace(',', '.'));

    [Fact]
    public void Uptime_ReadsLikeAClock()
    {
        Assert.Equal("2 d 3 h", ShellWidgets.Uptime(new TimeSpan(2, 3, 4, 0)));
        Assert.Equal("5 h 7 min", ShellWidgets.Uptime(new TimeSpan(5, 7, 0)));
        Assert.Equal("9 min", ShellWidgets.Uptime(TimeSpan.FromMinutes(9.5)));
    }

    [Fact]
    public void Glyphs_TrackLevels()
    {
        Assert.Equal("", ShellWidgets.VolumeGlyph(.5, muted: true));
        Assert.Equal("", ShellWidgets.VolumeGlyph(0, muted: false));
        Assert.Equal("", ShellWidgets.VolumeGlyph(.9, muted: false));
        Assert.Equal("", ShellWidgets.NetworkGlyph(true, wireless: false, null));
        Assert.Equal("", ShellWidgets.NetworkGlyph(true, wireless: true, 5));
        Assert.Equal("", ShellWidgets.NetworkGlyph(true, wireless: true, 1));
        Assert.Equal("", ShellWidgets.NetworkGlyph(false, wireless: true, 5));
    }

    [Fact]
    public void AccentFrom_KeepsTheHueButStaysReadableOnDark()
    {
        Assert.True(ConsoleTheme.TryParseColor(ShellWidgets.AccentFrom((20, 40, 120)), out var navy));
        Assert.True(navy.B > navy.R && navy.B > navy.G, "a navy wallpaper gives a blue accent");
        double luminance = (.2126 * navy.R + .7152 * navy.G + .0722 * navy.B) / 255;
        Assert.True(luminance > .3, $"too dark: {luminance}");

        Assert.True(ConsoleTheme.TryParseColor(ShellWidgets.AccentFrom((250, 250, 245)), out var white));
        Assert.True(Math.Max(white.R, Math.Max(white.G, white.B)) < 250, "near-white is toned down");
        Assert.Matches("^#[0-9A-F]{6}$", ShellWidgets.AccentFrom((200, 30, 30)));
    }

    [Fact]
    public void History_KeepsTheNewestReadingsAtTheRightEdge()
    {
        var history = new StatsHistory(4);
        foreach (double value in new[] { 10d, 20, 30, 40, 50 })
            history.Add(value);
        Assert.Equal(4, history.Count);
        Assert.Equal(50, history.Latest);
        var points = history.Points(30, 10, ceiling: 100);
        Assert.Equal(4, points.Count);
        Assert.Equal(30, points[^1].X, 3);
        Assert.Equal(5, points[^1].Y, 3);
        Assert.Equal(0, points[0].X, 3);
    }

    [Fact]
    public void History_ScalesRatesToTheirPeak()
    {
        var history = new StatsHistory(10);
        history.Add(double.NaN);
        history.Add(200);
        var points = history.Points(90, 20);
        Assert.Equal(2, points.Count);
        Assert.Equal(20, points[0].Y, 3); // NaN reads as 0.
        Assert.Equal(0, points[1].Y, 3); // The peak touches the top.
        Assert.Equal(80, points[0].X, 3);
    }

    [Fact]
    public void Preferences_RoundTripTheDesktopChoices()
    {
        var preferences = UiPreferences.Default with { Clock = ClockFace.Stacked, WidgetSystem = false, MatchWallpaper = true };
        var restored = UiPreferences.FromJson(preferences.ToJson());
        Assert.Equal(preferences, restored);
        Assert.Contains("\"clock\":\"stacked\"", preferences.ToJson());
        Assert.Equal(ClockFace.Grand, UiPreferences.FromJson("{\"clock\":\"nope\"}").Clock);
    }

    [Fact]
    public void Preferences_RoundTripTheBarStyleAndNightCard()
    {
        var preferences = UiPreferences.Default with { Bar = BarStyle.Kairos, WidgetNight = false };
        Assert.Contains("\"bar\":\"kairos\"", preferences.ToJson());
        Assert.Equal(preferences, UiPreferences.FromJson(preferences.ToJson()));
        Assert.Equal(BarStyle.Islands, UiPreferences.FromJson("{\"bar\":\"nope\"}").Bar);
        Assert.Equal(BarStyle.Islands, UiPreferences.FromJson("{}").Bar);
        Assert.True(UiPreferences.FromJson("{}").WidgetNight);
    }

    [Theory]
    [InlineData(20, 59, false)]
    [InlineData(21, 0, true)]
    [InlineData(23, 59, true)]
    [InlineData(0, 0, true)]
    [InlineData(4, 59, true)]
    [InlineData(5, 0, false)]
    [InlineData(12, 0, false)]
    public void Night_CoversLateEveningToEarlyMorning(int hour, int minute, bool night) =>
        Assert.Equal(night, ShellWidgets.IsNight(new DateTime(2026, 12, 3, hour, minute, 0)));

    [Fact]
    public void Night_HeadlineFollowsMidnight()
    {
        Assert.Equal("It's getting late", ShellWidgets.NightHeadline(new DateTime(2026, 12, 3, 22, 0, 0)));
        Assert.Equal("It's past midnight", ShellWidgets.NightHeadline(new DateTime(2026, 12, 4, 1, 0, 0)));
    }

    [Fact]
    public void NightProgress_RunsFromNineInTheEveningToTheWakeHour()
    {
        Assert.Equal(0, ShellWidgets.NightProgress(new DateTime(2026, 12, 3, 21, 0, 0)));
        Assert.Equal(.3, ShellWidgets.NightProgress(new DateTime(2026, 12, 4, 0, 0, 0)), 3); // 3 h of a 10 h night.
        Assert.Equal(.5, ShellWidgets.NightProgress(new DateTime(2026, 12, 4, 2, 0, 0)), 3);
        Assert.Equal(1, ShellWidgets.NightProgress(new DateTime(2026, 12, 4, 7, 0, 0)));
        Assert.Equal(1, ShellWidgets.NightProgress(new DateTime(2026, 12, 4, 9, 0, 0))); // Past wake: clamped.
    }

    [Fact]
    public void UntilWake_RollsToTheNextMorning()
    {
        Assert.Equal(new TimeSpan(8, 40, 0), ShellWidgets.UntilWake(new DateTime(2026, 12, 3, 22, 20, 0)));
        Assert.Equal(new TimeSpan(5, 30, 0), ShellWidgets.UntilWake(new DateTime(2026, 12, 4, 1, 30, 0)));
        Assert.Equal(TimeSpan.FromDays(1), ShellWidgets.UntilWake(new DateTime(2026, 12, 4, 7, 0, 0)));
    }

    [Theory]
    [InlineData(0, "0 min")]
    [InlineData(45, "45 min")]
    [InlineData(60, "1 h 00 min")]
    [InlineData(440, "7 h 20 min")]
    [InlineData(-5, "0 min")]
    public void Duration_ReadsInHoursAndMinutes(int minutes, string expected) =>
        Assert.Equal(expected, ShellWidgets.Duration(TimeSpan.FromMinutes(minutes)));
}
