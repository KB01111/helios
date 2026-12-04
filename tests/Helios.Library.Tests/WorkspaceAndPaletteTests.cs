using Helios.Library;
using Microsoft.Data.Sqlite;

namespace Helios.Library.Tests;

public sealed class WorkspaceTests : IDisposable
{
    private readonly string _directory = Path.Combine(Path.GetTempPath(), "helios-ws-" + Guid.NewGuid().ToString("N"));

    public WorkspaceTests() => Directory.CreateDirectory(_directory);

    public void Dispose()
    {
        SqliteConnection.ClearAllPools();
        Directory.Delete(_directory, recursive: true);
    }

    private string Db => Path.Combine(_directory, "library.db");

    [Fact]
    public void ProjectRootSurvivesStoreAndExport()
    {
        var workspace = Workspace.Defaults[0] with { ProjectRoot = @"C:\src\hello world" };
        var store = new LibraryStore(Db);
        store.SaveWorkspaces([workspace]);
        var stored = Assert.Single(store.ReadWorkspaces());
        var imported = Assert.Single(WorkspaceDocument.Import(WorkspaceDocument.Export([stored]), [])!);
        Assert.Equal(workspace.ProjectRoot, imported.ProjectRoot);
        Assert.Empty(imported.LaunchItems);
    }

    [Theory]
    [InlineData(@"C:\src\..\résumé\", @"C:\résumé")]
    [InlineData(@"src\project", null)]
    [InlineData(@"C:project", null)]
    [InlineData(@"\\server\share\project", null)]
    [InlineData(@"C:\src\bad|name", null)]
    public void ProjectRootNormalizesWithoutRemovingTheWorkspace(string input, string? expected)
    {
        var workspace = Workspace.Defaults[0] with { ProjectRoot = input };
        Assert.Equal(expected, workspace.Normalize()!.ProjectRoot);
    }

    [Fact]
    public void DefaultsAreValidAndNeverAutoLaunch()
    {
        Assert.All(Workspace.Defaults, workspace =>
        {
            var normalized = workspace.Normalize()!;
            Assert.Equal((workspace.Id, workspace.Name, workspace.Icon), (normalized.Id, normalized.Name, normalized.Icon));
            Assert.Equal(workspace.Items, normalized.Items);
            Assert.Empty(workspace.LaunchItems);
        });
        Assert.Equal(Workspace.Defaults.Count, Workspace.Defaults.Select(workspace => workspace.Id).Distinct().Count());
    }

    [Fact]
    public void SeedsOnceThenRespectsDeletion()
    {
        var store = new LibraryStore(Db);
        Assert.Equal(Workspace.Defaults.Select(w => w.Id), store.ReadOrSeedWorkspaces().Select(w => w.Id));
        store.SaveWorkspaces([]);
        Assert.Empty(new LibraryStore(Db).ReadOrSeedWorkspaces());
    }

    [Fact]
    public void SavesOrderRenameAndDuplicate()
    {
        var store = new LibraryStore(Db);
        var list = store.ReadOrSeedWorkspaces().ToList();
        var copy = list[0] with { Id = Workspace.NewId(list[0].Name, list.Select(w => w.Id)), Name = "Development copy" };
        Assert.Equal("development-2", copy.Id);
        list.Insert(0, copy);
        list[1] = list[1] with { Name = "Code" };
        store.SaveWorkspaces(list);
        var read = store.ReadWorkspaces();
        Assert.Equal("Development copy", read[0].Name);
        Assert.Equal("Code", read[1].Name);
        Assert.Throws<ArgumentException>(() => store.SaveWorkspaces([read[0], read[0]]));
        Assert.Equal(read.Count, store.ReadWorkspaces().Count); // The failed save rolled back.
    }

    [Fact]
    public void ExportImportRoundTripsAndRenamesClashes()
    {
        var json = WorkspaceDocument.Export(Workspace.Defaults.Take(2));
        Assert.Contains("\"schema\": \"helios.workspaces\"", json);
        Assert.Contains("\"kind\": \"app\"", json);
        Assert.DoesNotContain("launchItems", json);
        var imported = WorkspaceDocument.Import(json, ["development"])!;
        Assert.Equal(2, imported.Count);
        Assert.Equal("development-2", imported[0].Id);
        Assert.Equal("communication", imported[1].Id);
        Assert.Equal(Workspace.Defaults[0].Items, imported[0].Items);
        Assert.Null(imported[0].ProjectRoot);
    }

    [Theory]
    [InlineData("")]
    [InlineData("{not json")]
    [InlineData("""{"schema":"other","version":1,"workspaces":[]}""")]
    [InlineData("""{"schema":"helios.workspaces","version":99,"workspaces":[]}""")]
    public void ImportRefusesForeignOrFutureFiles(string json) => Assert.Null(WorkspaceDocument.Import(json, []));

    [Fact]
    public void ImportDropsUnsafeItems()
    {
        const string json = """
            {"schema":"helios.workspaces","version":1,"workspaces":[
              {"id":"x","name":"  Mixed  ","icon":"bogus","items":[
                {"kind":"website","title":"Docs","target":"https://learn.microsoft.com"},
                {"kind":"website","title":"Script","target":"javascript:alert(1)"},
                {"kind":"folder","title":"Relative","target":"..\\secrets"},
                {"kind":"command","title":"Shell","target":"cmd.exe /c del"},
                {"kind":"command","title":"Focus","target":"plugin:helios.focus/focus.start"}
              ]},
              {"id":"BAD ID","name":"x","icon":"","items":[]}
            ]}
            """;
        var workspace = Assert.Single(WorkspaceDocument.Import(json, [])!);
        Assert.Equal("Mixed", workspace.Name);
        Assert.Equal(Workspace.Icons[0], workspace.Icon);
        Assert.Equal(["Docs", "Focus"], workspace.Items.Select(item => item.Title));
    }

    [Fact]
    public void MigratesAnUnversionedDatabase()
    {
        // A library from before schema versioning: the original tables, user_version 0.
        using (var connection = new SqliteConnection($"Data Source={Db};Pooling=False"))
        {
            connection.Open();
            using var command = connection.CreateCommand();
            command.CommandText = """
                CREATE TABLE games (id TEXT PRIMARY KEY, title TEXT NOT NULL, source INTEGER NOT NULL, target TEXT NOT NULL, artwork TEXT, available INTEGER NOT NULL);
                CREATE TABLE preferences (id TEXT PRIMARY KEY, favorite INTEGER NOT NULL DEFAULT 0, last_launch INTEGER, pinned INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                INSERT INTO settings VALUES ('theme', 'kept');
                """;
            command.ExecuteNonQuery();
        }
        var store = new LibraryStore(Db);
        Assert.Equal(LibraryStore.SchemaVersion, store.Version);
        Assert.Equal("kept", store.GetSetting("theme"));
        store.RecordCommand("helios.settings", DateTimeOffset.UnixEpoch);
        Assert.Equal(1, store.ReadCommandHistory()["helios.settings"].Uses);
        Assert.Equal(LibraryStore.SchemaVersion, new LibraryStore(Db).Version);
    }

    [Fact]
    public void ToleratesADatabaseFromANewerHelios()
    {
        new LibraryStore(Db).SetSetting("x", "y");
        using (var connection = new SqliteConnection($"Data Source={Db};Pooling=False"))
        {
            connection.Open();
            using var command = connection.CreateCommand();
            command.CommandText = "PRAGMA user_version = 99;";
            command.ExecuteNonQuery();
        }
        var store = new LibraryStore(Db);
        Assert.Equal(99, store.Version);
        Assert.Equal("y", store.GetSetting("x"));
    }

    [Fact]
    public void CommandHistoryCountsUses()
    {
        var store = new LibraryStore(Db);
        store.RecordCommand("app:vscode", DateTimeOffset.UnixEpoch);
        store.RecordCommand("app:vscode", DateTimeOffset.UnixEpoch.AddDays(1));
        var use = store.ReadCommandHistory()["app:vscode"];
        Assert.Equal(2, use.Uses);
        Assert.Equal(DateTimeOffset.UnixEpoch.AddDays(1), use.LastUsed);
    }
}

public sealed class PaletteIdTests
{
    [Theory]
    [InlineData("helios.settings", true)]
    [InlineData("plugin:helios.focus/focus.start", true)]
    [InlineData("plugin:helios.focus/", false)]
    [InlineData("plugin:/x", false)]
    [InlineData("settings", false)]
    [InlineData("helios.Settings", false)]
    [InlineData("plugin:../x/y", false)]
    public void ValidatesIds(string id, bool valid) => Assert.Equal(valid, PaletteIds.IsValid(id));

    [Fact]
    public void ParsesPluginIds()
    {
        Assert.True(PaletteIds.TryParsePlugin(PaletteIds.Plugin("helios.focus", "focus.start"), out var plugin, out var command));
        Assert.Equal(("helios.focus", "focus.start"), (plugin, command));
        Assert.False(PaletteIds.TryParsePlugin("helios.settings", out _, out _));
    }
}

public sealed class PaletteTests
{
    private static PaletteItem Item(string id, string title, PaletteCategory category = PaletteCategory.App, params string[] keywords) =>
        new(id, title, null, category, "", keywords);

    private static readonly PaletteItem[] Items =
    [
        Item("app:vscode", "Visual Studio Code", PaletteCategory.App, "editor", "code"),
        Item("app:visualstudio", "Visual Studio 2026"),
        Item("app:terminal", "Terminal", PaletteCategory.App, "shell", "console"),
        Item("workspace:development", "Development", PaletteCategory.Workspace),
        Item("helios.settings", "Open settings", PaletteCategory.Setting, "preferences"),
    ];

    private static PaletteSearch Search(IReadOnlyDictionary<string, CommandUse>? history = null, params IPaletteProvider[] extra) =>
        new([new ListProvider("static", () => Items), new CalculatorProvider(), .. extra], () => history ?? new Dictionary<string, CommandUse>());

    [Theory]
    [InlineData("terminal", "app:terminal")]
    [InlineData("vsc", "app:vscode")]
    [InlineData("dev", "workspace:development")]
    [InlineData("preferences", "helios.settings")]
    [InlineData("shell", "app:terminal")]
    [InlineData("vscd", "app:vscode")]
    public async Task RanksTheExpectedItemFirst(string query, string expected)
    {
        var results = await Search().SearchAsync(query, 5, CancellationToken.None);
        Assert.Equal(expected, results[0].Item.Id);
    }

    [Fact]
    public async Task NonMatchesAreExcluded()
    {
        Assert.Empty(await Search().SearchAsync("zzqx", 5, CancellationToken.None));
    }

    [Fact]
    public async Task HistoryBoostsFrequentAndRecentChoices()
    {
        var now = new DateTimeOffset(2026, 12, 1, 0, 0, 0, TimeSpan.Zero);
        var history = new Dictionary<string, CommandUse> { ["app:visualstudio"] = new(12, now.AddHours(-1)) };
        var results = await Search(history).SearchAsync("visual", 5, CancellationToken.None, now);
        Assert.Equal("app:visualstudio", results[0].Item.Id);
        var empty = await Search(history).SearchAsync("", 5, CancellationToken.None, now);
        Assert.Equal("app:visualstudio", empty[0].Item.Id);
    }

    [Fact]
    public async Task SlowAndBrokenProvidersAreDropped()
    {
        var failures = new List<string>();
        var search = new PaletteSearch(
            [new ListProvider("static", () => Items), new SlowProvider(), new BrokenProvider()],
            () => new Dictionary<string, CommandUse>())
        { ProviderDeadline = TimeSpan.FromMilliseconds(50), ProviderFailed = (name, _) => { lock (failures) failures.Add(name); } };
        var watch = System.Diagnostics.Stopwatch.StartNew();
        var results = await search.SearchAsync("terminal", 5, CancellationToken.None);
        Assert.True(watch.ElapsedMilliseconds < 2000, $"{watch.ElapsedMilliseconds} ms");
        Assert.Equal("app:terminal", results[0].Item.Id);
        Assert.Equivalent(new[] { "slow", "broken" }, failures);
    }

    [Fact]
    public async Task CancellationAbandonsTheSearch()
    {
        using var cancellation = new CancellationTokenSource();
        cancellation.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => Search().SearchAsync("terminal", 5, cancellation.Token));
    }

    [Theory]
    [InlineData("2+2", "4")]
    [InlineData("= 2 * (3 + 4)", "14")]
    [InlineData("2^3^2", "512")]
    [InlineData("-3 + 10 % 4", "-1")]
    [InlineData("sqrt(16) + abs(-2)", "6")]
    [InlineData("1/3", "0.3333333333")]
    [InlineData("1_000 * 3", "3000")]
    public async Task CalculatesSafely(string expression, string result)
    {
        var results = await Search().SearchAsync(expression, 5, CancellationToken.None);
        Assert.Equal(PaletteCategory.Calculator, results[0].Item.Category);
        Assert.Equal(result, results[0].Item.Title);
    }

    [Theory]
    [InlineData("1/0")]
    [InlineData("2+")]
    [InlineData("((((1")]
    [InlineData("System.IO.File.Delete(1)")]
    [InlineData("t3-code")]
    public void RejectsBadExpressions(string expression) => Assert.Null(Calculator.TryEvaluate(expression));

    [Fact]
    public void DeepNestingIsRefused() => Assert.Null(Calculator.TryEvaluate(new string('(', 500) + "1" + new string(')', 500)));

    [Fact]
    public async Task ListsAFolder()
    {
        string folder = Path.Combine(Path.GetTempPath(), "helios-path-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(Path.Combine(folder, "projects"));
        File.WriteAllText(Path.Combine(folder, "notes.txt"), "");
        try
        {
            var provider = new PathProvider();
            var all = await provider.QueryAsync(folder + "\\", CancellationToken.None);
            Assert.Contains(all, item => item.Id == "path:" + Path.Combine(folder, "projects"));
            var filtered = await provider.QueryAsync(Path.Combine(folder, "note"), CancellationToken.None);
            var note = Assert.Single(filtered);
            Assert.Equal("notes.txt", note.Title);

            var search = new PaletteSearch([provider], () => new Dictionary<string, CommandUse>())
            { ProviderDeadline = TimeSpan.FromSeconds(5) };
            var results = await search.SearchAsync(Path.Combine(folder, "note"), 10, CancellationToken.None);
            Assert.Equal(note, Assert.Single(results).Item);
        }
        finally
        {
            Directory.Delete(folder, recursive: true);
        }
    }

    [Fact]
    public void PathProviderIgnoresNonPaths()
    {
        Assert.Null(PathProvider.Expand("terminal"));
        Assert.Null(PathProvider.Expand(@"\\server\share"));
        Assert.NotNull(PathProvider.Expand("~\\Documents"));
    }

    private sealed class SlowProvider : IPaletteProvider
    {
        public string Name => "slow";

        public async ValueTask<IReadOnlyList<PaletteItem>> QueryAsync(string query, CancellationToken cancellation)
        {
            await Task.Delay(TimeSpan.FromSeconds(30), CancellationToken.None); // Ignores cancellation on purpose.
            return [Item("slow", "terminal slow")];
        }
    }

    private sealed class BrokenProvider : IPaletteProvider
    {
        public string Name => "broken";

        public ValueTask<IReadOnlyList<PaletteItem>> QueryAsync(string query, CancellationToken cancellation) =>
            throw new InvalidOperationException("boom");
    }
}
