using System.Text.Json;
using Helios.Library;

namespace Helios.Library.Tests;

public sealed class ShellProjectFileTests : IDisposable
{
    private readonly string _directory = Directory.CreateTempSubdirectory("helios-projects-").FullName;

    [Fact]
    public void ImportsLegacyPinsWithoutDuplicatingOrReplacingExistingWorkspaces()
    {
        var saved = ShellProjectFile.CreateProject([], @"C:\dev\Existing", "Custom name");
        File.WriteAllText(Path.Combine(_directory, "shell-state.json"),
            """{"pinnedFolders":["c:\\DEV\\EXISTING\\",null,"C:\\dev\\Ångström Space","relative","\\\\server\\share"]}""");

        var imported = ShellProjectFile.ImportLegacyPins(_directory, [saved]);
        Assert.Collection(imported,
            existing => Assert.Same(saved, existing),
            project =>
            {
                Assert.Equal(@"C:\dev\Ångström Space", project.ProjectRoot);
                Assert.Equal("Ångström Space", project.Name);
                Assert.Empty(project.Items);
            });
        Assert.Same(imported, ShellProjectFile.ImportLegacyPins(_directory, imported));
    }

    [Fact]
    public void ProjectSnapshotReplacesOldStateAndCarriesPackagedCodingApp()
    {
        var project = ShellProjectFile.CreateProject([], @"C:\dev\Sample");
        string path = Path.Combine(_directory, ShellProjectFile.FileName);
        string editor = Path.Combine(_directory, "editor.exe");
        ShellProjectFile.Write(_directory, [project], new GameEntry("coding", "Editor", GameSource.App, editor));
        using (var json = JsonDocument.Parse(File.ReadAllText(path)))
        {
            Assert.Equal(project.ProjectRoot, json.RootElement.GetProperty("projects")[0].GetProperty("path").GetString());
            Assert.True(json.RootElement.GetProperty("codingApp").GetProperty("acceptsFolder").GetBoolean());
        }

        ShellProjectFile.Write(_directory, [], new GameEntry("coding", "Store editor", GameSource.App, "Editor_company!App"));
        using var updated = JsonDocument.Parse(File.ReadAllText(path));
        Assert.Equal(0, updated.RootElement.GetProperty("projects").GetArrayLength());
        var app = updated.RootElement.GetProperty("codingApp");
        Assert.Equal(@"shell:AppsFolder\Editor_company!App", app.GetProperty("target").GetString());
        Assert.False(app.GetProperty("acceptsFolder").GetBoolean());
    }

    [Fact]
    public void ImportLegacyPinsThrowsOnMalformedOrOversizedState()
    {
        string statePath = Path.Combine(_directory, "shell-state.json");
        File.WriteAllText(statePath, "{not valid json");
        Assert.ThrowsAny<JsonException>(() => ShellProjectFile.ImportLegacyPins(_directory, []));

        File.WriteAllText(statePath, new string(' ', 256 * 1024 + 1));
        Assert.Throws<InvalidDataException>(() => ShellProjectFile.ImportLegacyPins(_directory, []));
    }

    [Fact]
    public void CreateProjectUsesDriveRootWhenFolderHasNoLeafName()
    {
        var project = ShellProjectFile.CreateProject([], @"C:\");
        Assert.Equal(@"C:\", project.Name);
        Assert.Equal(@"C:\", project.ProjectRoot);
    }

    [Theory]
    [InlineData("Editor.lnk")]
    [InlineData("terminal:codex")]
    public void ProjectSnapshotCarriesFolderAwareCodingTargets(string target)
    {
        if (target.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase))
            target = Path.Combine(_directory, target);

        ShellProjectFile.Write(_directory, [], new GameEntry("coding", "Editor", GameSource.App, target));

        using var json = JsonDocument.Parse(File.ReadAllText(Path.Combine(_directory, ShellProjectFile.FileName)));
        var app = json.RootElement.GetProperty("codingApp");
        Assert.Equal(target, app.GetProperty("target").GetString());
        Assert.True(app.GetProperty("acceptsFolder").GetBoolean());
    }

    public void Dispose() => Directory.Delete(_directory, recursive: true);
}
