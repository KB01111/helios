namespace Helios.Library;

/// <summary>A reported position and seek window in the player's timeline, with an elapsed-time projection for display.</summary>
public readonly record struct MediaTimeline
{
    private readonly double _position;
    private readonly DateTimeOffset _updatedAt;
    private readonly double _rate;
    private readonly TimeSpan _start;
    private readonly TimeSpan _seekStart;
    private readonly TimeSpan _seekEnd;

    private MediaTimeline(TimeSpan start, double duration, double position, DateTimeOffset updatedAt, double rate,
        TimeSpan seekStart, TimeSpan seekEnd)
    {
        _start = start;
        Duration = duration;
        _position = position;
        _updatedAt = updatedAt;
        _rate = rate;
        _seekStart = seekStart;
        _seekEnd = seekEnd;
    }

    public double Duration { get; }
    public bool CanSeek => _seekEnd > _seekStart;
    public double SeekStart => _seekStart.TotalSeconds - _start.TotalSeconds;
    public double SeekEnd => _seekEnd.TotalSeconds - _start.TotalSeconds;

    public static MediaTimeline? Create(TimeSpan start, TimeSpan end, TimeSpan position, DateTimeOffset updatedAt,
        double rate, bool canSeek, TimeSpan minSeek, TimeSpan maxSeek)
    {
        double duration = end.TotalSeconds - start.TotalSeconds;
        if (duration <= 0)
            return null;

        if (minSeek == TimeSpan.Zero && maxSeek == TimeSpan.Zero)
        {
            minSeek = start;
            maxSeek = end;
        }
        var first = minSeek > start ? minSeek : start;
        var last = maxSeek < end ? maxSeek : end;
        if (!canSeek || last <= first)
            first = last = start;

        return new MediaTimeline(start, duration, Math.Clamp(position.TotalSeconds - start.TotalSeconds, 0, duration),
            updatedAt, double.IsFinite(rate) ? rate : 0, first, last);
    }

    public double Elapsed(DateTimeOffset now)
    {
        double sinceUpdate = _updatedAt < DateTimeOffset.UnixEpoch ? 0 : Math.Max(0, (now - _updatedAt).TotalSeconds);
        return Math.Clamp(_position + sinceUpdate * _rate, 0, Duration);
    }

    public TimeSpan? SeekPosition(double elapsed)
    {
        if (!CanSeek || !double.IsFinite(elapsed))
            return null;
        double target = _start.TotalSeconds + elapsed;
        if (target <= _seekStart.TotalSeconds)
            return _seekStart;
        if (target >= _seekEnd.TotalSeconds)
            return _seekEnd;
        return TimeSpan.FromSeconds(target);
    }
}
