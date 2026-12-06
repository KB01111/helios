using System.Buffers.Binary;
using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using Helios.Plugin.Client;

namespace Helios.Plugin.Tests;

/// <summary>
/// Drives <see cref="ShellLink"/> against an in-process pipe server that speaks the frames of
/// native/crates/helios-ipc/src/shell.rs (little-endian u32 length, JSON tagged by "type").
/// </summary>
public sealed class ShellLinkTests
{
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(5);

    [Fact]
    public void PipeNameCarriesTheUserSid() =>
        Assert.Matches(@"^helios-shell-ipc-S-1-5-[0-9-]+$", ShellLink.PipeName());

    [Fact]
    public async Task ReceivesProjectEditImmediatelyAfterHello()
    {
        string name = "helios-shell-test-" + Guid.NewGuid().ToString("N");
        await using var server = Server(name);
        var accept = server.WaitForConnectionAsync();
        var received = new TaskCompletionSource<ShellLinkMessage>(TaskCreationOptions.RunContinuationsAsynchronously);
        var connecting = ShellLink.ConnectAsync(Timeout, CancellationToken.None, name,
            receive: message => received.TrySetResult(message));
        await accept;
        await ReadAsync(server);

        await WriteAsync(server, """{"type":"hello","protocol":1,"client":"helios-gpui-shell"}""");
        await WriteAsync(server, """{"type":"pin_folder","path":"C:\\source\\Project"}""");
        await using var link = await connecting;
        var edit = await received.Task.WaitAsync(Timeout);
        Assert.Equal("pin_folder", edit.Type);
        Assert.Equal(@"C:\source\Project", edit.Body.GetProperty("path").GetString());
    }

    [Fact]
    public async Task HandshakesThenExchangesMessages()
    {
        string name = "helios-shell-test-" + Guid.NewGuid().ToString("N");
        await using var server = Server(name);
        var accept = server.WaitForConnectionAsync();
        var connecting = ShellLink.ConnectAsync(Timeout, CancellationToken.None, name);
        await accept;

        Assert.Equal("""{"type":"hello","protocol":1,"client":"helios-hub"}""", await ReadAsync(server));
        await WriteAsync(server, """{"type":"hello","protocol":1,"client":"helios-gpui-shell"}""");
        await using var link = await connecting;

        var received = new TaskCompletionSource<ShellLinkMessage>(TaskCreationOptions.RunContinuationsAsynchronously);
        link.MessageReceived += message => received.TrySetResult(message);
        // Malformed frames are skipped and a future string tag is passed through.
        await WriteAsync(server, "not json");
        await WriteAsync(server, """{"type":123}""");
        await WriteAsync(server, """{"type":"future_settings","page":"sound"}""");
        var open = await received.Task.WaitAsync(Timeout);
        Assert.Equal("future_settings", open.Type);
        Assert.Equal("sound", open.Body.GetProperty("page").GetString());

        await link.SendThemeChangedAsync();
        Assert.Equal("""{"type":"theme_changed"}""", await ReadAsync(server));
        await link.SendOpenSettingsAsync(null);
        Assert.Equal("""{"type":"open_settings","page":null}""", await ReadAsync(server));
        await link.SendHubClosingAsync();
        Assert.Equal("""{"type":"hub_closing"}""", await ReadAsync(server));

        var gone = new TaskCompletionSource<Exception?>(TaskCreationOptions.RunContinuationsAsynchronously);
        link.Disconnected += error => gone.TrySetResult(error);
        server.Disconnect();
        await gone.Task.WaitAsync(Timeout);
        Assert.False(link.IsConnected);
        // The maintenance loop can start waiting after the disconnect has already occurred.
        await link.Completion.WaitAsync(Timeout);
    }

    [Fact]
    public async Task RejectsAnotherProtocolVersion()
    {
        string name = "helios-shell-test-" + Guid.NewGuid().ToString("N");
        await using var server = Server(name);
        var accept = server.WaitForConnectionAsync();
        var connecting = ShellLink.ConnectAsync(Timeout, CancellationToken.None, name);
        await accept;
        await ReadAsync(server);
        await WriteAsync(server, """{"type":"hello","protocol":2,"client":"future"}""");
        await Assert.ThrowsAsync<IOException>(() => connecting);
    }

    [Fact]
    public async Task FailsFastWhenNoShellIsRunning() =>
        await Assert.ThrowsAnyAsync<Exception>(() =>
            ShellLink.ConnectAsync(TimeSpan.FromMilliseconds(100), CancellationToken.None, "helios-shell-test-absent-" + Guid.NewGuid().ToString("N")));

    // Real buffers, like the shell's tokio server (64 KiB): with the default of 0 a write waits for its reader.
    private static NamedPipeServerStream Server(string name) => new(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
        PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly, 64 * 1024, 64 * 1024);

    private static async Task WriteAsync(Stream stream, string json)
    {
        byte[] body = Encoding.UTF8.GetBytes(json);
        var frame = new byte[4 + body.Length];
        BinaryPrimitives.WriteUInt32LittleEndian(frame, (uint)body.Length);
        body.CopyTo(frame, 4);
        await stream.WriteAsync(frame);
        await stream.FlushAsync();
    }

    private static async Task<string> ReadAsync(Stream stream)
    {
        var header = new byte[4];
        await stream.ReadExactlyAsync(header).AsTask().WaitAsync(Timeout);
        var body = new byte[BinaryPrimitives.ReadUInt32LittleEndian(header)];
        await stream.ReadExactlyAsync(body).AsTask().WaitAsync(Timeout);
        // Normalize the whitespace so the assertion pins content, not formatting.
        using var document = JsonDocument.Parse(body);
        return JsonSerializer.Serialize(document.RootElement);
    }
}
