using System.Text;
using System.Text.Json.Nodes;
using Helios.Library;

namespace Helios.Library.Tests;

public sealed class ShellThemeFileTests : IDisposable
{
    private readonly string _root = Directory.CreateTempSubdirectory("helios-theme-").FullName;
    private string ThemePath => Path.Combine(_root, ShellThemeFile.FileName);

    public void Dispose() => Directory.Delete(_root, recursive: true);

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void DesktopPaletteReadsLiveOverrides(bool withBom)
    {
        File.WriteAllText(ThemePath, """{"name":"Ink","color":{"surfaceMatte":"#2b2c2d","glassElevated":"#313233ee","accent":"#26b486"}}""",
            new UTF8Encoding(withBom));
        Assert.True(ShellThemeFile.TryReadDesktopTheme(ThemePath, out var palette, out var accent));
        Assert.Equal("#2B2C2D", palette.SurfaceMatte);
        Assert.Equal("#313233EE", palette.GlassElevated);
        Assert.Equal(DesktopPalette.Ink.GlassBase, palette.GlassBase);
        Assert.Equal("#26B486", accent);
    }

    [Theory]
    [InlineData("""{"color":{"surfaceMatte":"graphite"}}""")]
    [InlineData("""{"color":{"glassElevated":"#303030","glassElevted":"#404040"}}""")]
    [InlineData("""{"color":{"surfaceMatte":"#FF0000","accent":"#26b486"},"metrics":{"cardRadius":"big"}}""")]
    [InlineData("""{"metrics":{"cardRadius":null}}""")]
    [InlineData("""{"font":{"ui":123}}""")]
    [InlineData("""{"type":{"typo":14}}""")]
    [InlineData("""{"version":2}""")]
    [InlineData("""{"$schema":null}""")]
    [InlineData("""{"future":true}""")]
    public void DesktopThemeRejectsTheWholeInvalidEdit(string text)
    {
        File.WriteAllText(ThemePath, text);
        Assert.False(ShellThemeFile.TryReadDesktopTheme(ThemePath, out _, out var accent));
        Assert.Null(accent);
    }

    [Fact]
    public void DesktopThemeAcceptsFiniteSizesTheShellClamps()
    {
        File.WriteAllText(ThemePath, """{"metrics":{"cardPadding":-20,"cardRadius":900},"type":{"label":1}}""");
        Assert.True(ShellThemeFile.TryReadDesktopTheme(ThemePath, out var palette, out _));
        Assert.Equal(DesktopPalette.PixelPerch, palette);
    }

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
        Assert.Equal(ShellThemeFile.PresetWrite.Saved, ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
        var root = JsonNode.Parse(File.ReadAllText(ThemePath))!;
        Assert.Equal("Blue Space", (string)root["name"]!);
        Assert.Equal("#22C55E", (string)root["color"]!["accent"]!);
        Assert.Null(root["color"]!["glassBase"]);
        Assert.Equal(64, (int)root["metrics"]!["dockHeight"]!);
        Assert.Same(DesktopPalette.BlueSpace, DesktopPalette.For(ShellThemeFile.ReadPresetName(ThemePath)));
        // Already that preset: nothing to write.
        Assert.Equal(ShellThemeFile.PresetWrite.Unchanged, ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
    }

    [Fact]
    public void WritePreset_CreatesAFileAndLeavesABrokenOneAlone()
    {
        Assert.Equal(ShellThemeFile.PresetWrite.Saved, ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
        Assert.Equal("Blue Space", ShellThemeFile.ReadPresetName(ThemePath));
        File.WriteAllText(ThemePath, "{ not json");
        Assert.Equal(ShellThemeFile.PresetWrite.Failed, ShellThemeFile.WritePreset(ThemePath, DesktopPalette.Ink));
        Assert.Equal("{ not json", File.ReadAllText(ThemePath));
        Assert.Null(ShellThemeFile.ReadPresetName(ThemePath));
    }

    [Fact]
    public void WritePreset_RefusesAnAccentTheShellWouldRejectAndLeavesTheFile()
    {
        string text = "{ \"name\": \"Ink\", \"color\": { \"accent\": \"blue\" } }";
        File.WriteAllText(ThemePath, text);
        Assert.Equal(ShellThemeFile.PresetWrite.Failed, ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
        Assert.Equal(text, File.ReadAllText(ThemePath));
        // A valid custom accent, with or without alpha, is kept.
        File.WriteAllText(ThemePath, "{ \"name\": \"Ink\", \"color\": { \"accent\": \"#22c55e\", \"accentGlow\": \"#22C55E47\" } }");
        Assert.Equal(ShellThemeFile.PresetWrite.Saved, ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
        Assert.Equal("#22c55e", ShellThemeFile.ReadAccent(ThemePath)?.ToLowerInvariant());
    }

    [Fact]
    public void WritePreset_KeepsTheOldFileWhenTheResultWouldBeTooLarge()
    {
        string text = "{\"name\":\"Ink\",\"font\":{\"ui\":\"" + new string('a', 65_493) + "\"}}";
        File.WriteAllText(ThemePath, text);
        Assert.Equal(ShellThemeFile.PresetWrite.Failed, ShellThemeFile.WritePreset(ThemePath, DesktopPalette.BlueSpace));
        Assert.Equal(text, File.ReadAllText(ThemePath));
        Assert.Empty(Directory.GetFiles(_root, "*.tmp"));
    }

    [Fact]
    public void TryReadPresetName_SeparatesAMissingNameFromAFileItCannotRead()
    {
        Assert.True(ShellThemeFile.TryReadPresetName(ThemePath, out string? none) && none is null);
        File.WriteAllText(ThemePath, "{ \"version\": 1 }");
        Assert.True(ShellThemeFile.TryReadPresetName(ThemePath, out none) && none is null);
        File.WriteAllText(ThemePath, "{ not json");
        Assert.False(ShellThemeFile.TryReadPresetName(ThemePath, out _));
    }

    [Fact]
    public void Lighten_MatchesTheShellDefaultPair()
    {
        // The shell's default accentBright (#60A5FA) is close to #3B82F6 lightened by about a third.
        Assert.Equal("#80AEF9", ShellThemeFile.Lighten((0x3B, 0x82, 0xF6), 0.35));
        Assert.Equal("#FFFFFF", ShellThemeFile.Lighten((0, 0, 0), 1));
    }
}
