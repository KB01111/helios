using System.Text;
using System.Text.Json;
using Helios.Plugin.Client;

namespace Helios.Plugin.Tests;

/// <summary>The same JSON shapes as native/crates/helios-ipc's tests: a change on either side fails here.</summary>
public sealed class ProtocolTests
{
    [Fact]
    public void RequestMatchesTheRustShape()
    {
        var body = Protocol.Request(7, "invoke", 250, writer =>
        {
            writer.WriteStartObject();
            writer.WriteString("plugin", "helios.focus");
            writer.WriteString("command", "start");
            writer.WriteStartObject("args");
            writer.WriteNumber("minutes", 25);
            writer.WriteEndObject();
            writer.WriteEndObject();
        });
        Assert.Equal(
            """{"kind":"request","id":7,"timeout_ms":250,"call":{"method":"invoke","params":{"plugin":"helios.focus","command":"start","args":{"minutes":25}}}}""",
            Encoding.UTF8.GetString(body));
    }

    [Fact]
    public void UnitCallsHaveNoParams() =>
        Assert.Equal("""{"kind":"request","id":1,"call":{"method":"health"}}""", Encoding.UTF8.GetString(Protocol.Request(1, "health", null, null)));

    [Fact]
    public void CancelMatchesTheRustShape() =>
        Assert.Equal("""{"kind":"cancel","id":9}""", Encoding.UTF8.GetString(Protocol.Cancel(9)));

    [Fact]
    public void ParsesResponsesAndEvents()
    {
        var ok = Assert.IsType<Incoming.Response>(Protocol.Parse("""{"kind":"response","id":3,"ok":{"message":"Done"}}"""u8.ToArray()));
        Assert.Equal("Done", ok.Ok!.Value.Deserialize(CoreJson.Default.InvokeResult)!.Message);

        var error = Assert.IsType<Incoming.Response>(Protocol.Parse("""{"kind":"response","id":4,"error":{"code":"budget_exceeded","message":"slow"}}"""u8.ToArray()));
        Assert.Equal(new CoreError(CoreErrorCode.BudgetExceeded, "slow"), error.Error);

        var e = Assert.IsType<Incoming.Event>(Protocol.Parse("""{"kind":"event","topic":"plugin.state","payload":{"id":"helios.focus"}}"""u8.ToArray()));
        Assert.Equal("plugin.state", e.Topic);
    }

    [Fact]
    public void ParsesPluginInfoAndWidgets()
    {
        const string info = """
            {"id":"helios.focus","name":"Helios Focus","version":"1.0.0","description":"","runtime":"wasm","bundled":true,
             "state":"needs_consent","requested":["notifications"],"granted":[],"surfaces":["island"],
             "stats":{"calls":2,"failures":0,"fuel_consumed":10,"peak_memory_bytes":1114112,"total_call_micros":5,"instantiations":1}}
            """;
        var plugin = JsonSerializer.Deserialize(info, CoreJson.Default.PluginInfo)!;
        Assert.Equal(PluginState.NeedsConsent, plugin.State);
        Assert.Equal(1114112UL, plugin.Stats!.PeakMemoryBytes);

        const string widget = """
            {"title":"Focus","nodes":[{"kind":"row","key":"root","emphasis":"normal"},
             {"kind":"progress","parent":0,"key":"p","value":0.5,"emphasis":"accent"}],"refresh_after_ms":1000}
            """;
        var parsed = JsonSerializer.Deserialize(widget, CoreJson.Default.Widget)!;
        Assert.Equal(NodeKind.Progress, parsed.Nodes[1].Kind);
        Assert.Equal(0u, parsed.Nodes[1].Parent);
        Assert.Equal(Emphasis.Accent, parsed.Nodes[1].Emphasis);
        Assert.Equal(1000u, parsed.RefreshAfterMs);
    }

    [Fact]
    public async Task FramesRoundTripAndOversizeIsRefused()
    {
        var stream = new MemoryStream();
        var body = Protocol.Request(1, "health", null, null);
        stream.Write(Protocol.Frame(body));
        stream.Write(BitConverter.GetBytes((uint)Protocol.MaxFrameBytes + 1));
        stream.Position = 0;
        Assert.Equal(body, await Protocol.ReadFrameAsync(stream, CancellationToken.None));
        await Assert.ThrowsAsync<InvalidDataException>(() => Protocol.ReadFrameAsync(stream, CancellationToken.None));
        Assert.Null(await Protocol.ReadFrameAsync(new MemoryStream(), CancellationToken.None));
        Assert.Throws<ArgumentException>(() => Protocol.Frame(new byte[Protocol.MaxFrameBytes + 1]));
    }
}
