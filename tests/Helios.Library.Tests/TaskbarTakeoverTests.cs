namespace Helios.Library.Tests;

/// <summary>
/// The hub's half of the taskbar takeover. The restore rules mirror <c>plan::restore_state</c> in
/// native/shell/helios-guard, so both languages put back the same state.
/// </summary>
public class TaskbarTakeoverTests
{
    [Fact]
    public void AutoHideIsAddedAndTheRestKept()
    {
        Assert.Equal(TaskbarTakeover.AutoHide, TaskbarTakeover.TakeoverState(0));
        Assert.Equal(0x3u, TaskbarTakeover.TakeoverState(0x2));
        Assert.Null(TaskbarTakeover.TakeoverState(TaskbarTakeover.AutoHide));
    }

    [Theory]
    [InlineData(0u, 1u, 1u, 0u)] // Normal: Helios set auto-hide and it is still on.
    [InlineData(2u, 3u, 3u, 2u)]
    [InlineData(0u, 1u, 0u, null)] // The user turned auto-hide off meanwhile: their choice stays.
    [InlineData(1u, null, 1u, null)] // Auto-hide was on before Helios: nothing to put back.
    [InlineData(0u, null, 1u, 0u)] // A guard killed before recording what it set.
    public void TheOriginalGoesBackUnlessTheUserChoseSomethingNewer(uint original, uint? applied, uint current, uint? expected) =>
        Assert.Equal(expected, TaskbarTakeover.RestoreState(original, applied, current));

    [Fact]
    public void NoRecordedOriginalIsNeverGuessed() => Assert.Null(TaskbarTakeover.RestoreState(null, 1, 1));

    [Fact]
    public void AFailedHandoffReturnsToWindowsAndNeverHidesInProcess()
    {
        Assert.Equal(GuardStopReaction.ReturnToWindows, TaskbarTakeover.OnGuardExit((int)GuardExit.NotVerified, false, 0));
        Assert.Equal(GuardStopReaction.ReturnToWindows, TaskbarTakeover.OnGuardExit(-1, false, 0)); // Killed.
        Assert.Equal(GuardStopReaction.ReturnToWindows, TaskbarTakeover.OnGuardExit((int)GuardExit.SetupFailed, false, 0));
    }

    [Fact]
    public void ABusySessionIsRetriedAFewTimes()
    {
        Assert.Equal(GuardStopReaction.RetryGuard, TaskbarTakeover.OnGuardExit((int)GuardExit.Busy, false, 0));
        Assert.Equal(GuardStopReaction.ReturnToWindows,
            TaskbarTakeover.OnGuardExit((int)GuardExit.Busy, false, TaskbarTakeover.GuardRetries));
    }

    [Fact]
    public void DesktopsTakeoverAndTheUsersChoiceAreLeftAlone()
    {
        Assert.Equal(GuardStopReaction.None, TaskbarTakeover.OnGuardExit((int)GuardExit.OtherOwner, false, 0));
        Assert.Equal(GuardStopReaction.None, TaskbarTakeover.OnGuardExit((int)GuardExit.UserChanged, false, 0));
        Assert.Equal(GuardStopReaction.None, TaskbarTakeover.OnGuardExit((int)GuardExit.NoExplorer, false, 0));
        Assert.Equal(GuardStopReaction.None, TaskbarTakeover.OnGuardExit((int)GuardExit.RestoreIncomplete, false, 0));
    }

    [Fact]
    public void HeliosRecoveryEndsHeliosModeEvenWhenTheHubReleasedTheGuard()
    {
        Assert.Equal(GuardStopReaction.LeaveHeliosMode, TaskbarTakeover.OnGuardExit((int)GuardExit.Recovered, false, 0));
        Assert.Equal(GuardStopReaction.LeaveHeliosMode, TaskbarTakeover.OnGuardExit((int)GuardExit.Recovered, true, 0));
        Assert.Equal(GuardStopReaction.None, TaskbarTakeover.OnGuardExit((int)GuardExit.NotVerified, true, 0));
    }

    [Fact]
    public void RecordsOfBothVersionsAreRead()
    {
        // Version 2, as plan.rs writes it (the shape its own test pins).
        var current = TaskbarTakeover.ReadRecord(
            """{"version":2,"ownerPid":42,"ownerStarted":133000000000000000,"ownerKind":"desktop","phase":"preparing","taskbarState":2,"appliedState":3,"guardPid":43,"releaseEvent":"Local\\HeliosTaskbarGuard.Release.42.0","updatedMs":1}""");
        Assert.Equal(new TaskbarTakeover.Record(2, 3, "desktop", "preparing"), current);
        // Version 1: no phase means the taskbar was hidden.
        Assert.Equal(new TaskbarTakeover.Record(2, null, null, "active"), TaskbarTakeover.ReadRecord("""{"ownerPid":7,"taskbarState":2}"""));
    }

    [Theory]
    [InlineData("""{"ownerPid":7,"taskbarState":4096}""")]
    [InlineData("""{"ownerPid":7,"appliedState":-1}""")]
    public void StatesWindowsNeverReportsAreDropped(string json)
    {
        var record = TaskbarTakeover.ReadRecord(json);
        Assert.NotNull(record);
        Assert.Null(record.Value.TaskbarState);
        Assert.Null(record.Value.AppliedState);
    }

    [Theory]
    [InlineData("")]
    [InlineData("{\"ownerPid\":")]
    [InlineData("[]")]
    [InlineData("""{"taskbarState":0}""")]
    [InlineData("""{"ownerPid":"x"}""")]
    [InlineData("""{"ownerPid":1,"phase":"exploded"}""")]
    public void DamageIsNotARecord(string json) => Assert.Null(TaskbarTakeover.ReadRecord(json));
}
