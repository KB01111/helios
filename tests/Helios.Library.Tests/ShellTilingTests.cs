using System.Text.Json;

namespace Helios.Library.Tests;

public sealed class ShellTilingTests
{
    private static ShellTilingState? Read(string json) => ShellTilingState.Read(JsonDocument.Parse(json).RootElement);

    [Fact]
    public void ReadsTheShellsTilingMessage()
    {
        var state = Read("""{"type":"tiling","revision":3,"active":true,"paused":false,"windows":2,"workspace":"code"}""");
        Assert.Equal(new ShellTilingState(3, true, false, 2, "code"), state);
        Assert.Equal("Helios Desktop is tiling the Code workspace (2 windows).", state!.Describe());
    }

    [Fact]
    public void OptionalFieldsDefault() =>
        Assert.Equal(new ShellTilingState(1, false, false, 0, null), Read("""{"type":"tiling","revision":1,"active":false}"""));

    [Theory]
    [InlineData("""{"type":"tiling","active":true}""")]
    [InlineData("""{"type":"tiling","revision":"3","active":true}""")]
    [InlineData("""{"type":"tiling","revision":-1,"active":true}""")]
    [InlineData("""{"type":"tiling","revision":3,"active":"yes"}""")]
    [InlineData("""[1,2,3]""")]
    public void MalformedMessagesAreIgnored(string json) => Assert.Null(Read(json));

    [Fact]
    public void AnOlderStateFromTheSameShellIsIgnoredButANewShellStartsOver()
    {
        var newer = new ShellTilingState(5, true, false, 3, null);
        var older = new ShellTilingState(4, false, false, 0, null);
        Assert.False(ShellTilingState.Replaces(newer, sameConnection: true, older));
        Assert.True(ShellTilingState.Replaces(older, sameConnection: true, newer));
        Assert.True(ShellTilingState.Replaces(newer, sameConnection: false, new ShellTilingState(1, true, false, 1, null)));
        Assert.True(ShellTilingState.Replaces(null, sameConnection: true, older));
    }

    [Fact]
    public void DescribesPausedAndOff()
    {
        Assert.Equal("Helios Desktop is not tiling windows.", new ShellTilingState(1, false, false, 0, null).Describe());
        Assert.Contains("paused", new ShellTilingState(1, true, true, 2, null).Describe());
        Assert.Equal("Helios Desktop is tiling (1 window).", new ShellTilingState(1, true, false, 1, null).Describe());
    }
}
