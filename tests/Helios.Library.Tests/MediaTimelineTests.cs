using Helios.Library;

namespace Helios.Library.Tests;

public sealed class MediaTimelineTests
{
    private static readonly DateTimeOffset ReferenceTime = new(2026, 12, 3, 12, 0, 0, TimeSpan.Zero);

    [Fact]
    public void ReadOnlyTimelineAdvancesEvenWhenThePlayerDoesNotAllowSeeking()
    {
        var timeline = Make(start: 30, end: 100, position: 40, rate: 1.5, seek: false);

        Assert.Equal(70, timeline.Duration);
        Assert.Equal(25, timeline.Elapsed(ReferenceTime.AddSeconds(10)));
        Assert.Equal(10, timeline.Elapsed(ReferenceTime.AddSeconds(-5)));
        Assert.Equal(70, timeline.Elapsed(ReferenceTime.AddMinutes(2)));
        Assert.Null(timeline.SeekPosition(15));
    }

    [Fact]
    public void PausedPositionStaysPutAndSeekUsesAbsoluteMediaTime()
    {
        var timeline = Make(start: 30, end: 120, position: 65, rate: 0, seek: true, minSeek: 40, maxSeek: 105);

        Assert.Equal(35, timeline.Elapsed(ReferenceTime.AddHours(1)));
        Assert.Equal(TimeSpan.FromSeconds(40), timeline.SeekPosition(0));
        Assert.Equal(TimeSpan.FromSeconds(65), timeline.SeekPosition(35));
        Assert.Equal(TimeSpan.FromSeconds(105), timeline.SeekPosition(90));
        Assert.Null(timeline.SeekPosition(double.NaN));
    }

    [Fact]
    public void MissingSeekBoundsUseTheReportedTrackRangeWhenSeekingIsEnabled()
    {
        var timeline = Make(start: 10, end: 70, position: 30, rate: 1, seek: true);

        Assert.True(timeline.CanSeek);
        Assert.Equal(TimeSpan.FromSeconds(10), timeline.SeekPosition(0));
        Assert.Equal(TimeSpan.FromSeconds(70), timeline.SeekPosition(100));
    }

    [Fact]
    public void UnknownDurationHasNoTimelineAndMissingTimestampKeepsReportedPosition()
    {
        Assert.Null(MediaTimeline.Create(TimeSpan.Zero, TimeSpan.Zero, TimeSpan.Zero, ReferenceTime, 1, true,
            TimeSpan.Zero, TimeSpan.Zero));

        var timeline = MediaTimeline.Create(TimeSpan.Zero, TimeSpan.FromSeconds(30), TimeSpan.FromSeconds(12),
            DateTimeOffset.FromFileTime(0), 1, false, TimeSpan.Zero, TimeSpan.Zero)!.Value;
        Assert.Equal(12, timeline.Elapsed(ReferenceTime));
    }

    private static MediaTimeline Make(int start, int end, int position, double rate, bool seek, int minSeek = 0, int maxSeek = 0) =>
        MediaTimeline.Create(TimeSpan.FromSeconds(start), TimeSpan.FromSeconds(end), TimeSpan.FromSeconds(position),
            ReferenceTime, rate, seek, TimeSpan.FromSeconds(minSeek), TimeSpan.FromSeconds(maxSeek))!.Value;
}
