using System.Diagnostics;
using Helios.Plugin.Client;

namespace Helios.Plugin.Tests;

/// <summary>
/// Cross-language tests against a real helios-core.exe with the Helios Focus plugin installed. They need the Rust
/// build (`cargo build -p helios-core` in native/) and the plugin (`plugins/focus/plugin.wasm`). CI builds both
/// first and sets HELIOS_CORE_EXE and HELIOS_FOCUS_WASM; locally the default build paths are used.
/// </summary>
public sealed class CoreIntegrationTests : IAsyncLifetime
{
    private readonly string _root = Path.Combine(Path.GetTempPath(), "helios-core-it-" + Guid.NewGuid().ToString("N"));
    private CoreSupervisor? _core;

    private static string RepoRoot
    {
        get
        {
            var directory = new DirectoryInfo(AppContext.BaseDirectory);
            while (directory is not null && !File.Exists(Path.Combine(directory.FullName, "Helios.slnx")))
                directory = directory.Parent;
            return directory?.FullName ?? throw new InvalidOperationException("Run the tests from inside the repository.");
        }
    }

    private static string CoreExe =>
        Environment.GetEnvironmentVariable("HELIOS_CORE_EXE") is { Length: > 0 } path ? path
        : new[] { "release", "debug" }.Select(c => Path.Combine(RepoRoot, "native", "target", c, "helios-core.exe")).FirstOrDefault(File.Exists)
          ?? throw new FileNotFoundException("Build helios-core first: cargo build -p helios-core (in native/), or set HELIOS_CORE_EXE.");

    private static string FocusWasm =>
        Environment.GetEnvironmentVariable("HELIOS_FOCUS_WASM") is { Length: > 0 } path ? path
        : Path.Combine(RepoRoot, "plugins", "focus", "plugin.wasm") is var local && File.Exists(local) ? local
        : throw new FileNotFoundException("Build the focus plugin first (see plugins/focus), or set HELIOS_FOCUS_WASM.");

    public Task InitializeAsync()
    {
        string bundled = Path.Combine(_root, "plugins", "focus");
        Directory.CreateDirectory(bundled);
        File.Copy(FocusWasm, Path.Combine(bundled, "plugin.wasm"));
        File.Copy(Path.Combine(RepoRoot, "plugins", "focus", "helios-plugin.toml"), Path.Combine(bundled, "helios-plugin.toml"));
        _core = new CoreSupervisor(new CoreOptions(
            CoreExe, Path.Combine(_root, "state"), Path.Combine(_root, "plugins"), null,
            PipeName: $@"\\.\pipe\helios-core-it-{Guid.NewGuid():N}", IdleExitSeconds: 30));
        return Task.CompletedTask;
    }

    public async Task DisposeAsync()
    {
        if (_core is not null)
            await _core.DisposeAsync();
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    [Fact]
    public async Task StartsOnDemandAndRunsThePlugin()
    {
        var core = _core!;
        Assert.Equal(CoreStatus.Idle, core.Status);
        var watch = Stopwatch.StartNew();
        var health = await core.HealthAsync();
        Assert.Equal(CoreStatus.Running, core.Status);
        Assert.Equal(CoreResourceState.Startup, health!.Policy);
        Assert.True(watch.Elapsed < TimeSpan.FromSeconds(5), $"cold start took {watch.ElapsedMilliseconds} ms");

        AssertDefaultPlugins(await core.ListPluginsAsync());
        Assert.Contains(await core.ListCommandsAsync(), command => command.Id == "focus.start");

        Assert.Equal("Focus session started: 15 minutes", await core.InvokeAsync("helios.focus", "focus.start", """{"minutes":15}"""));
        var widget = await core.RenderAsync("helios.focus", "island");
        Assert.NotNull(widget);
        Assert.Contains(widget!.Nodes, node => node is { Kind: NodeKind.Button, Action: "focus.toggle" });

        await core.SetPolicyAsync(CoreResourceState.Game);
        Assert.Equal(CoreResourceState.Game, (await core.HealthAsync())!.Policy);

        var error = await Assert.ThrowsAsync<CoreException>(() => core.InvokeAsync("helios.focus", "focus.unknown"));
        Assert.Equal(CoreErrorCode.PluginFailed, error.Error.Code);
        var missing = await Assert.ThrowsAsync<CoreException>(() => core.RenderAsync("nobody.here", "island"));
        Assert.Equal(CoreErrorCode.NotFound, missing.Error.Code);
    }

    [Fact]
    public async Task RecoversAfterTheBackendCrashes()
    {
        var core = _core!;
        await core.HealthAsync();
        int first = core.ProcessId!.Value;

        var disconnected = new TaskCompletionSource();
        core.StatusChanged += status => { if (status == CoreStatus.Restarting) disconnected.TrySetResult(); };
        Process.GetProcessById(first).Kill();
        await disconnected.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(CoreStatus.Restarting, core.Status);

        // The first restart waits one second of backoff, then the next call brings the backend back.
        await Assert.ThrowsAsync<CoreUnavailableException>(() => core.HealthAsync());
        await Task.Delay(TimeSpan.FromSeconds(1.1));
        var health = await core.HealthAsync();
        Assert.NotNull(health);
        Assert.NotEqual(first, core.ProcessId);
        Assert.Equal(CoreStatus.Running, core.Status);
        AssertDefaultPlugins(await core.ListPluginsAsync());
    }

    private static void AssertDefaultPlugins(IReadOnlyList<PluginInfo> plugins)
    {
        Assert.Equal(
            new[] { ("helios.ai", PluginState.Disabled), ("helios.focus", PluginState.Ready) },
            plugins.OrderBy(p => p.Id, StringComparer.Ordinal).Select(p => (p.Id, p.State)));
    }

    [Fact]
    public async Task ShutsTheBackendDownWithTheShell()
    {
        var core = _core!;
        await core.HealthAsync();
        var process = Process.GetProcessById(core.ProcessId!.Value);
        await core.DisposeAsync();
        _core = null;
        Assert.True(process.WaitForExit(3000), "helios-core exits when the shell disposes it");
    }

    [Fact]
    public async Task AMissingExecutableIsReportedNotThrownIntoTheShell()
    {
        await using var missing = new CoreSupervisor(new CoreOptions(Path.Combine(_root, "nope.exe"), _root, null, null,
            PipeName: $@"\\.\pipe\helios-core-missing-{Guid.NewGuid():N}"));
        await Assert.ThrowsAsync<CoreUnavailableException>(() => missing.HealthAsync());
        Assert.Equal(CoreStatus.Unavailable, missing.Status);
        Assert.Contains("not installed", missing.LastError);
    }
}
