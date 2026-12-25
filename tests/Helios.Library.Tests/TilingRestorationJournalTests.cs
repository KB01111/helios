using Helios.Library;

namespace Helios.Library.Tests;

public sealed class TilingRestorationJournalTests
{
    [Theory]
    [InlineData(1, 100, 200, true)]
    [InlineData(2, 100, 200, false)]
    [InlineData(1, 101, 200, false)]
    [InlineData(1, 100, 201, false)]
    [InlineData(1, 0, 0, false)]
    public void QueuedShortcutMatchesOnlyTheCapturedForegroundOwner(int window, uint process, uint thread, bool expected)
    {
        var pressed = new TilingWindowIdentity(1, 100, 200);
        Assert.Equal(expected, pressed.Matches(new TilingWindowIdentity(window, process, thread)));
        Assert.False(default(TilingWindowIdentity).Matches(default));
    }

    [Fact]
    public void FailedPlacementCaptureDoesNotAdmitWindowAndCanRetry()
    {
        var journal = new TilingRestorationJournal<TileRect>();
        var original = new TileRect(20, 40, 800, 600);
        Assert.False(journal.TryRemember(1, 100, 200, () => null));
        Assert.Empty(journal.Windows);
        Assert.False(journal.MatchesOwner(1, 100, 200));
        Assert.True(journal.TryRemember(1, 100, 200, () => original));
        Assert.True(journal.TryTake(1, 100, 200, out var recovered));
        Assert.Equal(original, recovered);
    }

    [Fact]
    public void RetileAndReadoptKeepTheOriginalRatherThanTheTile()
    {
        var journal = new TilingRestorationJournal<TileRect>();
        var original = new TileRect(20, 40, 800, 600);
        Assert.True(journal.TryRemember(1, 100, 200, () => original));
        Assert.True(journal.TryRemember(1, 100, 200, () => throw new InvalidOperationException("do not recapture")));
        Assert.True(journal.MatchesOwner(1, 100, 200));
        Assert.True(journal.TryTake(1, 100, 200, out var recovered));
        Assert.Equal(original, recovered);
        Assert.Empty(journal.Windows);
    }

    [Theory]
    [InlineData(101, 200)]
    [InlineData(100, 201)]
    [InlineData(0, 0)]
    public void NeverRestoreARecycledOrUnidentifiedHandle(uint process, uint thread)
    {
        var journal = new TilingRestorationJournal<TileRect>();
        Assert.True(journal.TryRemember(1, 100, 200, () => new TileRect(20, 40, 800, 600)));
        Assert.False(journal.MatchesOwner(1, process, thread));
        Assert.False(journal.TryTake(1, process, thread, out _));
        Assert.Empty(journal.Windows);
    }

    [Fact]
    public void ANewOwnerMustCaptureItsOwnPlacement()
    {
        var journal = new TilingRestorationJournal<TileRect>();
        Assert.True(journal.TryRemember(1, 100, 200, () => new TileRect(20, 40, 800, 600)));
        Assert.False(journal.TryRemember(1, 101, 201, () => null));
        Assert.Empty(journal.Windows);
        var current = new TileRect(200, 300, 400, 500);
        Assert.True(journal.TryRemember(1, 101, 201, () => current));
        Assert.True(journal.TryTake(1, 101, 201, out var recovered));
        Assert.Equal(current, recovered);
    }

    [Theory]
    [InlineData(1, 101, 200)]
    [InlineData(1, 100, 201)]
    [InlineData(1, 0, 0)]
    [InlineData(0, 0, 0)]
    public void FailedFreshAdmissionDoesNotLeaveAnOrphanedRestorePoint(int window, uint process, uint thread)
    {
        var journal = new TilingRestorationJournal<TileRect>();
        var original = new TileRect(20, 40, 800, 600);
        var observed = new TilingWindowIdentity(window, process, thread);
        // Current Consider captures then validates after capture. A failed validation
        // should not leave a restore point for a window we never admitted.
        Assert.False(journal.TryRememberForAdmission(1, 100, 200, () => original, () => observed));
        Assert.Empty(journal.Windows);
    }

    [Fact]
    public void AdmissionRecheckKeepsPreviouslyMovedWindowsRestorePointWhenOwnerIsTemporarilyUnreadable()
    {
        var journal = new TilingRestorationJournal<TileRect>();
        var original = new TileRect(20, 40, 800, 600);
        Assert.True(journal.TryRememberForAdmission(1, 100, 200, () => original,
            () => new TilingWindowIdentity(1, 100, 200)));
        Assert.False(journal.TryRememberForAdmission(1, 100, 200,
            () => throw new InvalidOperationException("do not recapture"),
            () => new TilingWindowIdentity(1, 0, 0)));
        Assert.True(journal.TryTake(1, 100, 200, out var recovered));
        Assert.Equal(original, recovered);
    }

    [Theory]
    [InlineData(1, 101, 200)]
    [InlineData(0, 0, 0)]
    public void AdmissionRecheckEvictsPreviouslyMovedWindowsOnDefinitiveOwnershipLoss(int window, uint process, uint thread)
    {
        var journal = new TilingRestorationJournal<TileRect>();
        var original = new TileRect(20, 40, 800, 600);
        Assert.True(journal.TryRemember(1, 100, 200, () => original));
        Assert.False(journal.TryRememberForAdmission(1, 100, 200,
            () => throw new InvalidOperationException("do not recapture"),
            () => new TilingWindowIdentity(window, process, thread)));
        Assert.Empty(journal.Windows);
        Assert.True(journal.TryRememberForAdmission(1, 101, 201, () => original,
            () => new TilingWindowIdentity(1, 101, 201)));
    }

    [Fact]
    public void DestroyNotificationEndsOwnershipEvenIfSameThreadReusesHandle()
    {
        var journal = new TilingRestorationJournal<TileRect>();
        var current = new TileRect(200, 300, 400, 500);
        Assert.True(journal.TryRemember(1, 100, 200, () => new TileRect(20, 40, 800, 600)));
        journal.Remove(1);
        Assert.True(journal.TryRemember(1, 100, 200, () => current));
        Assert.True(journal.TryTake(1, 100, 200, out var recovered));
        Assert.Equal(current, recovered);
    }
}
