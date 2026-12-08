using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Helios.Library.Tests;

/// <summary>
/// Runs the golden tiling fixtures (<c>tests/fixtures/tiling</c>) against <see cref="TilingWorkspace"/>. Helios
/// Desktop's Rust port (<c>native/shell/helios-tiling</c>) runs the same files, so a rule that changes on one side
/// fails on the other. This side is the reference: with <c>HELIOS_TILING_BLESS=1</c> it writes what it computed
/// into each step's <c>expect</c>, which a reviewer then reads in the diff.
/// </summary>
public sealed class TilingFixtureTests
{
    private static string FixtureFolder()
    {
        for (var folder = new DirectoryInfo(AppContext.BaseDirectory); folder is not null; folder = folder.Parent)
        {
            string candidate = Path.Combine(folder.FullName, "tests", "fixtures", "tiling");
            if (Directory.Exists(candidate))
                return candidate;
        }
        throw new DirectoryNotFoundException("tests/fixtures/tiling not found above the test output folder.");
    }

    public static TheoryData<string> Fixtures()
    {
        var data = new TheoryData<string>();
        foreach (string path in Directory.GetFiles(FixtureFolder(), "*.json").Order(StringComparer.Ordinal))
            data.Add(Path.GetFileName(path));
        return data;
    }

    [Fact]
    public void ThereAreFixtures() => Assert.NotEmpty(Fixtures());

    /// <summary>The hub's tiler and Helios Desktop's take the same mutex, so the two never tile at once.</summary>
    [Fact]
    public void BothTilersShareOneSessionMutex()
    {
        string root = Path.GetFullPath(Path.Combine(FixtureFolder(), "..", "..", ".."));
        string rust = File.ReadAllText(Path.Combine(root, "native", "shell", "helios-gpui-shell", "src", "tiler_win32.rs"));
        Assert.Contains($"pub const MUTEX_NAME: &str = r\"{TilingPolicy.SessionMutexName}\";", rust);
    }

    [Theory]
    [MemberData(nameof(Fixtures))]
    public void FixtureMatches(string name)
    {
        string path = Path.Combine(FixtureFolder(), name);
        var fixture = JsonNode.Parse(File.ReadAllText(path))!.AsObject();
        var layout = fixture["layout"]!.GetValue<string>() switch
        {
            "master" => TilingLayout.Master,
            var other => throw new InvalidDataException($"{name}: unknown layout {other}"),
        };
        bool bless = Environment.GetEnvironmentVariable("HELIOS_TILING_BLESS") == "1";
        var workspace = new TilingWorkspace(layout);
        var steps = fixture["steps"]!.AsArray();
        for (int index = 0; index < steps.Count; index++)
        {
            var step = steps[index]!.AsObject();
            JsonNode? actual = Run(workspace, step);
            if (bless)
            {
                step["expect"] = actual?.DeepClone();
                continue;
            }
            Assert.True(step.ContainsKey("expect"), $"{name} step {index} ({step["op"]}) has no expect; bless the fixture.");
            // Compared as JSON values, so property order in a hand-edited fixture does not matter (as in Rust).
            Assert.True(JsonNode.DeepEquals(step["expect"], actual),
                $"{name} step {index} ({step.ToJsonString()}): expected {step["expect"]?.ToJsonString() ?? "null"}, got {actual?.ToJsonString() ?? "null"}");
        }
        if (bless)
            File.WriteAllText(path, Format(fixture));
    }

    private static JsonNode? Run(TilingWorkspace workspace, JsonObject step)
    {
        long Window(string key) => step[key]!.GetValue<long>();
        TileDirection Direction() => step["direction"]!.GetValue<string>() switch
        {
            "left" => TileDirection.Left,
            "right" => TileDirection.Right,
            "up" => TileDirection.Up,
            "down" => TileDirection.Down,
            var other => throw new InvalidDataException($"unknown direction {other}"),
        };
        static JsonNode? Id(long? window) => window is { } w ? JsonValue.Create(w) : null;

        switch (step["op"]!.GetValue<string>())
        {
            case "add": return JsonValue.Create(workspace.Add(Window("window")));
            case "remove": return JsonValue.Create(workspace.Remove(Window("window")));
            case "focus": return JsonValue.Create(workspace.Focus(Window("window")));
            case "swap": return JsonValue.Create(workspace.Swap(Window("first"), Window("second")));
            case "swapDirection": return JsonValue.Create(workspace.Swap(Direction()));
            case "resize": return JsonValue.Create(workspace.Resize(Direction()));
            case "toggleFullscreen": return JsonValue.Create(workspace.ToggleFullscreen());
            case "neighbor": return Id(workspace.Neighbor(Direction()));
            case "windowAt": return Id(workspace.WindowAt(step["x"]!.GetValue<int>(), step["y"]!.GetValue<int>()));
            case "state":
                return new JsonObject
                {
                    ["windows"] = new JsonArray(workspace.Windows.Select(w => (JsonNode?)JsonValue.Create(w)).ToArray()),
                    ["focused"] = Id(workspace.Focused),
                    ["fullscreen"] = Id(workspace.Fullscreen),
                };
            case "arrange":
                var area = step["area"]!.AsArray().Select(v => v!.GetValue<int>()).ToArray();
                var placements = workspace.Arrange(
                    new TileRect(area[0], area[1], area[2], area[3]), step["inner"]!.GetValue<int>(), step["outer"]!.GetValue<int>());
                return new JsonArray(placements.Select(p => (JsonNode?)new JsonArray(
                    JsonValue.Create(p.Window), JsonValue.Create(p.Rect.X), JsonValue.Create(p.Rect.Y),
                    JsonValue.Create(p.Rect.Width), JsonValue.Create(p.Rect.Height), JsonValue.Create(p.OnScreen))).ToArray());
            case var op:
                throw new InvalidDataException($"unknown op {op}");
        }
    }

    /// <summary>One step per line, so a blessed change reads as a short diff.</summary>
    private static string Format(JsonObject fixture)
    {
        var text = new StringBuilder();
        text.Append("{\n");
        text.Append("  \"description\": ").Append(fixture["description"]!.ToJsonString(Options)).Append(",\n");
        text.Append("  \"layout\": ").Append(fixture["layout"]!.ToJsonString(Options)).Append(",\n");
        text.Append("  \"steps\": [\n");
        var steps = fixture["steps"]!.AsArray();
        for (int index = 0; index < steps.Count; index++)
            text.Append("    ").Append(steps[index]!.ToJsonString(Options)).Append(index < steps.Count - 1 ? ",\n" : "\n");
        text.Append("  ]\n}\n");
        return text.ToString();
    }

    private static readonly JsonSerializerOptions Options = new() { Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping };
}
