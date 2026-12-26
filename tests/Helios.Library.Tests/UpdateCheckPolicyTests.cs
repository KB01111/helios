using System.Globalization;
using Helios.Library;

namespace Helios.Library.Tests;

public sealed class UpdateCheckPolicyTests
{
    private static readonly DateTimeOffset Now = new(2026, 12, 25, 10, 0, 0, TimeSpan.Zero);

    [Fact]
    public async Task Failed_timestamp_save_blocks_automatic_network_check()
    {
        int writes = 0;
        var admission = await UpdateCheckPolicy.ReserveAsync(Now, automatic: true, _ => { writes++; return Task.FromResult(false); });
        Assert.False(admission.MayCheck);
        Assert.False(admission.Persisted);
        Assert.Equal(1, writes);
    }

    [Fact]
    public async Task An_explicit_manual_check_can_proceed_with_a_visible_persistence_warning()
    {
        int writes = 0;
        var admission = await UpdateCheckPolicy.ReserveAsync(Now, automatic: false, _ => { writes++; return Task.FromResult(false); });
        Assert.True(admission.MayCheck);
        Assert.False(admission.Persisted);
        Assert.Equal(1, writes);
    }

    [Fact]
    public async Task Successful_timestamp_reservation_permits_check_after_one_write()
    {
        var writes = new List<string>();
        var admission = await UpdateCheckPolicy.ReserveAsync(Now, automatic: true, value => { writes.Add(value); return Task.FromResult(true); });
        Assert.True(admission.MayCheck);
        Assert.True(admission.Persisted);
        Assert.Equal(Now, DateTimeOffset.Parse(Assert.Single(writes), CultureInfo.InvariantCulture));
    }

    [Fact]
    public void Automatic_check_throttles_restarts_and_does_not_repeat_when_clock_moves_backwards()
    {
        Assert.False(UpdateCheckPolicy.AutomaticCheckDue(Now, Now));
        Assert.False(UpdateCheckPolicy.AutomaticCheckDue(Now.AddHours(11).AddMinutes(59), Now));
        Assert.True(UpdateCheckPolicy.AutomaticCheckDue(Now.AddHours(12), Now));
        Assert.False(UpdateCheckPolicy.AutomaticCheckDue(Now.AddMinutes(-1), Now));
    }
}
