using System.Text.Json.Nodes;
using Helios.Library;

namespace Helios.Library.Tests;

public sealed class ShellThemeFileTests : IDisposable
{
    private readonly string _root = Directory.CreateTempSubdirectory("helios-theme-").FullName;
    private string ThemePath => Path.Combine(_root, ShellThemeFile.FileName);

    public void Dispose() => Directory.Delete(_root, recursive: true);

    [Fact]
    public void WriteAccent_CreatesAPartialThemeTheShellAccepts()
    {
        Assert.True(ShellThemeFile.WriteAccent(ThemePath, "#3b82f6"));
        var root = JsonNode.Parse(File.ReadAllText(ThemePath))!;
        Assert.Equal(1, (int)root["version"]!);
        Assert.Equal("#3B82F6", (string)root["color"]!["accent"]!);
        Assert.Equal("#3B82F647", (string)root["color"]!["accentGlow"]!);
        Assert.Equal("#3B82F6", ShellThemeFile.ReadAccent(ThemePath));
    }

    [Fact]
    public async Task WriteAccent_WaitsWhileTheShellHoldsTheLock()
    {
        File.WriteAllText(ThemePath, "{ \"version\": 1, \"name\": \"Ink\" }");
        // The shell (helios-theme) holds theme.json.lock exclusively while it switches presets.
        var held = new FileStream(ThemePath + ".lock", FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
        var write = Task.Run(() => ShellThemeFile.WriteAccent(ThemePath, "#22C55E"));
        await Task.Delay(150);
        Assert.False(write.IsCompleted);
        File.WriteAllText(ThemePath, "{ \"version\": 1, \"name\": \"Blue Space\" }");
        held.Dispose();
        Assert.True(await write);
        var root = JsonNode.Parse(File.ReadAllText(ThemePath))!;
        Assert.Equal("Blue Space", (string)root["name"]!);
        Assert.Equal("#22C55E", ShellThemeFile.ReadAccent(ThemePath));
        Assert.Empty(Directory.GetFiles(_root, "*.tmp"));
    }

    [Fact]
    public void WriteAccent_KeepsEverythingElseInTheFile()
    {
        File.WriteAllText(ThemePath, """
            { "version": 1, "name": "Mine", "color": { "accent": "#22C55E", "glassBase": "#090F1EB8" }, "metrics": { "dockHeight": 64 } }
            """);
        Assert.True(ShellThemeFile.WriteAccent(ThemePath, "#9DB0FF"));
        var root = JsonNode.Parse(File.ReadAllText(ThemePath))!;
        Assert.Equal("Mine", (string)root["name"]!);
        Assert.Equal("#090F1EB8", (string)root["color"]!["glassBase"]!);
        Assert.Equal(64, (int)root["metrics"]!["dockHeight"]!);
        Assert.Equal("#9DB0FF", ShellThemeFile.ReadAccent(ThemePath));
        // Writing the same accent again changes nothing, so the shell's watcher is not woken for no reason.
        Assert.False(ShellThemeFile.WriteAccent(ThemePath, "#9db0ff"));
    }

    [Fact]
    public void BadInputLeavesTheFileAlone()
    {
        File.WriteAllText(ThemePath, "{ half written");
        Assert.False(ShellThemeFile.WriteAccent(ThemePath, "#3B82F6"));
        Assert.Equal("{ half written", File.ReadAllText(ThemePath));
        Assert.Null(ShellThemeFile.ReadAccent(ThemePath));
        Assert.False(ShellThemeFile.WriteAccent(ThemePath, "blue"));
        Assert.Null(ShellThemeFile.ReadAccent(Path.Combine(_root, "missing.json")));
    }

    [Theory]
    [InlineData("[]")]
    [InlineData("42")]
    [InlineData("""{"color":[]}""")]
    [InlineData("""{"color":"blue"}""")]
    public void ReadAccent_ReturnsNullWhenThemeOrColorIsNotAnObject(string json)
    {
        File.WriteAllText(ThemePath, json);
        Assert.Null(ShellThemeFile.ReadAccent(ThemePath));
    }

    [Fact]
    public void ReadAccent_DropsAnAlphaChannel()
    {
        File.WriteAllText(ThemePath, """{ "color": { "accent": "#3b82f6cc" } }""");
        Assert.Equal("#3B82F6", ShellThemeFile.ReadAccent(ThemePath));
    }

    [Fact]
    public void WritePreset_KeepsTheAccentAndDropsTheOtherColors()
    {
        File.WriteAllText(ThemePath, """
            { "version": 1, "name": "Ink", "color": { "accent": "#22C55E", "glassBase": "#090F1EB8" }, "metrics": { "dockHeight": 64 } }
            """);
        Assert.Equal(DesktopPalette.Ink, DesktopPalette.For(ShellThemeFile.ReadPresetName(ThemePath)));
        Assert.True(ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
        var root = JsonNode.Parse(File.ReadAllText(ThemePath))!;
        Assert.Equal("Blue Space", (string)root["name"]!);
        Assert.Equal("#22C55E", (string)root["color"]!["accent"]!);
        Assert.Null(root["color"]!["glassBase"]);
        Assert.Equal(64, (int)root["metrics"]!["dockHeight"]!);
        Assert.Same(DesktopPalette.BlueSpace, DesktopPalette.For(ShellThemeFile.ReadPresetName(ThemePath)));
        // Already that preset: nothing to write.
        Assert.False(ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
    }

    [Fact]
    public void WritePreset_CreatesAFileAndLeavesABrokenOneAlone()
    {
        Assert.True(ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
        Assert.Equal("Blue Space", ShellThemeFile.ReadPresetName(ThemePath));
        File.WriteAllText(ThemePath, "{ not json");
        Assert.False(ShellThemeFile.WritePreset(ThemePath, DesktopPalette.Ink));
        Assert.Equal("{ not json", File.ReadAllText(ThemePath));
        Assert.Null(ShellThemeFile.ReadPresetName(ThemePath));
    }

    [Fact]
    public void Lighten_MatchesTheShellDefaultPair()
    {
        // The shell's default accentBright (#60A5FA) is close to #3B82F6 lightened by about a third.
        Assert.Equal("#80AEF9", ShellThemeFile.Lighten((0x3B, 0x82, 0xF6), 0.35));
        Assert.Equal("#FFFFFF", ShellThemeFile.Lighten((0, 0, 0), 1));
    }
}
