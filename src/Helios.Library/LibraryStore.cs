using System.Text.Json;
using Microsoft.Data.Sqlite;

namespace Helios.Library;

public sealed class LibraryStore
{
    private readonly string _connectionString;

    /// <summary>The schema this build writes. Each entry in <see cref="Migrations"/> moves the database up one version.</summary>
    public const int SchemaVersion = 2;

    private static readonly string[] Migrations =
    [
        // 1: the original library. IF NOT EXISTS keeps databases from before versioning (user_version 0) intact.
        """
        CREATE TABLE IF NOT EXISTS games (
            id TEXT PRIMARY KEY, title TEXT NOT NULL, source INTEGER NOT NULL,
            target TEXT NOT NULL, artwork TEXT, available INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS preferences (
            id TEXT PRIMARY KEY, favorite INTEGER NOT NULL DEFAULT 0, last_launch INTEGER, pinned INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        """,
        // 2: workspaces and command palette history.
        """
        CREATE TABLE IF NOT EXISTS workspaces (id TEXT PRIMARY KEY, position INTEGER NOT NULL, json TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS command_history (id TEXT PRIMARY KEY, uses INTEGER NOT NULL, last_used INTEGER NOT NULL);
        """,
    ];

    public LibraryStore(string path)
    {
        _connectionString = new SqliteConnectionStringBuilder { DataSource = path, Pooling = false }.ToString();
        using var connection = Open();
        using (var wal = connection.CreateCommand())
        {
            wal.CommandText = "PRAGMA journal_mode = WAL;";
            wal.ExecuteNonQuery();
        }
        Version = Migrate(connection);
    }

    /// <summary>The schema version of the database after opening it.</summary>
    public int Version { get; }

    /// <summary>
    /// Applies each pending migration in its own transaction, so a failure leaves the database at the last good
    /// version. A database from a newer Helios is left as it is: this build reads the tables it knows.
    /// </summary>
    private static int Migrate(SqliteConnection connection)
    {
        using var read = connection.CreateCommand();
        read.CommandText = "PRAGMA user_version;";
        int version = Convert.ToInt32(read.ExecuteScalar(), System.Globalization.CultureInfo.InvariantCulture);
        for (int next = version + 1; next <= Migrations.Length; next++)
        {
            using var transaction = connection.BeginTransaction();
            using var migrate = connection.CreateCommand();
            migrate.Transaction = transaction;
            migrate.CommandText = Migrations[next - 1] + $"\nPRAGMA user_version = {next};";
            migrate.ExecuteNonQuery();
            transaction.Commit();
            version = next;
        }
        return version;
    }

    /// <summary>
    /// Opens the library and proves it can be read. A database that SQLite reports as corrupt or not a database is
    /// moved aside (with its WAL files) and replaced by an empty library, so the Xbox mode home never stays broken.
    /// </summary>
    /// <returns>The store, and the path of the moved-aside file when recovery happened.</returns>
    public static (LibraryStore Store, string? Quarantined) OpenOrRecover(string path)
    {
        try
        {
            var store = new LibraryStore(path);
            store.ReadGames();
            store.GetSetting("theme");
            return (store, null);
        }
        catch (SqliteException error) when (error.SqliteErrorCode is SqliteCorrupt or SqliteNotADatabase)
        {
            SqliteConnection.ClearAllPools();
            string quarantined = $"{path}.corrupt-{DateTime.UtcNow:yyyyMMddHHmmss}";
            File.Move(path, quarantined, overwrite: true);
            foreach (string suffix in (string[])["-wal", "-shm"])
            {
                if (File.Exists(path + suffix))
                    File.Move(path + suffix, quarantined + suffix, overwrite: true);
            }
            return (new LibraryStore(path), quarantined);
        }
    }

    /// <summary>
    /// Reads settings without creating or migrating the database, so the window can pick its mode and accent before
    /// the first frame. Missing, locked or damaged files return no values.
    /// </summary>
    public static IReadOnlyDictionary<string, string> PeekSettings(string path, params string[] keys)
    {
        var values = new Dictionary<string, string>(StringComparer.Ordinal);
        if (keys.Length == 0 || !File.Exists(path))
            return values;
        try
        {
            string connection = new SqliteConnectionStringBuilder
            {
                DataSource = path, Mode = SqliteOpenMode.ReadOnly, Pooling = false, DefaultTimeout = 1,
            }.ToString();
            using var db = new SqliteConnection(connection);
            db.Open();
            using var command = db.CreateCommand();
            command.CommandText = "SELECT value FROM settings WHERE key = $key";
            var parameter = command.Parameters.Add("$key", SqliteType.Text);
            foreach (string key in keys)
            {
                parameter.Value = key;
                if (command.ExecuteScalar() is string value)
                    values[key] = value;
            }
        }
        catch (SqliteException)
        {
            // OpenOrRecover deals with damaged files once the library loads.
        }
        return values;
    }

    private const int SqliteCorrupt = 11;
    private const int SqliteNotADatabase = 26;

    public IReadOnlyList<GameEntry> ReadGames()
    {
        using var connection = Open();
        using var command = connection.CreateCommand();
        command.CommandText = """
            SELECT g.id, g.title, g.source, g.target, g.artwork, g.available, COALESCE(p.favorite, 0), p.last_launch, COALESCE(p.pinned, 0)
            FROM games g LEFT JOIN preferences p ON p.id = g.id
            ORDER BY g.title COLLATE NOCASE, g.id
            """;
        using var reader = command.ExecuteReader();
        var entries = new List<GameEntry>();
        while (reader.Read())
        {
            entries.Add(new GameEntry(reader.GetString(0), reader.GetString(1), (GameSource)reader.GetInt32(2),
                reader.GetString(3), reader.IsDBNull(4) ? null : reader.GetString(4), reader.GetBoolean(5),
                reader.GetBoolean(6), reader.IsDBNull(7) ? null : DateTimeOffset.FromUnixTimeMilliseconds(reader.GetInt64(7)),
                reader.GetBoolean(8)));
        }

        return entries;
    }

    public void ApplyScan(GameSource source, IEnumerable<GameEntry> games, bool complete)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        ApplyScan(transaction, source, games, complete);
        transaction.Commit();
    }

    public IReadOnlySet<string> ReadPinnedWindowsTargets()
    {
        using var connection = Open();
        return ReadPinnedWindowsTargets(connection, null);
    }

    private static HashSet<string> ReadPinnedWindowsTargets(SqliteConnection connection, SqliteTransaction? transaction)
    {
        using var command = connection.CreateCommand();
        command.Transaction = transaction;
        command.CommandText = """
            SELECT g.target FROM games g JOIN preferences p ON g.id = p.id
            WHERE g.source = $source AND p.pinned = 1
            """;
        command.Parameters.AddWithValue("$source", (int)GameSource.Windows);
        using var reader = command.ExecuteReader();
        var targets = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        while (reader.Read())
            targets.Add(reader.GetString(0));
        return targets;
    }

    public bool ApplyWindowsScan(GameScan scan, IReadOnlySet<string> expectedPins)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        if (!ReadPinnedWindowsTargets(connection, transaction).SetEquals(expectedPins))
            return false;

        ApplyScan(transaction, GameSource.Windows, scan.Games, scan.Complete);
        transaction.Commit();
        return true;
    }

    private static void ApplyScan(SqliteTransaction transaction, GameSource source, IEnumerable<GameEntry> games, bool complete)
    {
        var connection = transaction.Connection!;
        if (complete)
        {
            using var reset = connection.CreateCommand();
            reset.Transaction = transaction;
            // Apps added by hand are not part of the suggestion scan, so a complete scan must not retire them.
            reset.CommandText = source == GameSource.App
                ? "UPDATE games SET available = 0 WHERE source = $source AND id NOT IN (SELECT id FROM preferences WHERE pinned = 1)"
                : "UPDATE games SET available = 0 WHERE source = $source";
            reset.Parameters.AddWithValue("$source", (int)source);
            reset.ExecuteNonQuery();
        }

        using var upsert = connection.CreateCommand();
        upsert.Transaction = transaction;
        upsert.CommandText = """
            INSERT INTO games (id, title, source, target, artwork, available)
            VALUES ($id, $title, $source, $target, $artwork, $available)
            ON CONFLICT(id) DO UPDATE SET title = excluded.title, target = excluded.target,
                artwork = COALESCE(excluded.artwork, games.artwork), available = excluded.available
            WHERE games.source = excluded.source
            """;
        upsert.Parameters.Add("$id", SqliteType.Text);
        upsert.Parameters.Add("$title", SqliteType.Text);
        upsert.Parameters.AddWithValue("$source", (int)source);
        upsert.Parameters.Add("$target", SqliteType.Text);
        upsert.Parameters.Add("$artwork", SqliteType.Text);
        upsert.Parameters.Add("$available", SqliteType.Integer);

        foreach (var game in games)
        {
            if (game.Source != source || string.IsNullOrWhiteSpace(game.Title) || !GameEntry.IsValidTarget(source, game.Target))
                throw new ArgumentException("The game does not have a valid target for its source.", nameof(games));
            upsert.Parameters["$id"].Value = game.Id;
            upsert.Parameters["$title"].Value = game.Title;
            upsert.Parameters["$target"].Value = game.Target;
            upsert.Parameters["$artwork"].Value = (object?)game.Artwork ?? DBNull.Value;
            upsert.Parameters["$available"].Value = game.IsAvailable;
            upsert.ExecuteNonQuery();
        }

    }

    public void SetFavorite(string id, bool favorite) => Execute("""
        INSERT INTO preferences (id, favorite) VALUES ($key, $value)
        ON CONFLICT(id) DO UPDATE SET favorite = excluded.favorite
        """, id, favorite);

    public void RecordLaunch(string id, DateTimeOffset date) => Execute("""
        INSERT INTO preferences (id, last_launch) VALUES ($key, $value)
        ON CONFLICT(id) DO UPDATE SET last_launch = excluded.last_launch
        """, id, date.ToUnixTimeMilliseconds());

    /// <summary>Adds a title the player chose by hand (a Store game, or an app) and keeps it across scans.</summary>
    public void AddPinnedGame(GameEntry game)
    {
        if (game.Source is not (GameSource.Windows or GameSource.App))
            throw new ArgumentException("Only Store titles and apps can be pinned.", nameof(game));
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        ApplyScan(transaction, game.Source, [game], complete: false);
        using var command = connection.CreateCommand();
        command.Transaction = transaction;
        command.CommandText = """
            INSERT INTO preferences (id, pinned) VALUES ($id, 1)
            ON CONFLICT(id) DO UPDATE SET pinned = 1
            """;
        command.Parameters.AddWithValue("$id", game.Id);
        command.ExecuteNonQuery();
        transaction.Commit();
    }

    public void RemoveGame(string id)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        using var command = connection.CreateCommand();
        command.Transaction = transaction;
        command.CommandText = """
            UPDATE preferences SET pinned = 0 WHERE id = $key;
            DELETE FROM games WHERE id = $key;
            """;
        command.Parameters.AddWithValue("$key", id);
        command.ExecuteNonQuery();
        transaction.Commit();
    }

    public string? GetSetting(string key)
    {
        using var connection = Open();
        using var command = connection.CreateCommand();
        command.CommandText = "SELECT value FROM settings WHERE key = $key";
        command.Parameters.AddWithValue("$key", key);
        return command.ExecuteScalar() as string;
    }

    public void SetSetting(string key, string value) => Execute("""
        INSERT INTO settings (key, value) VALUES ($key, $value)
        ON CONFLICT(key) DO UPDATE SET value = excluded.value
        """, key, value);

    // ---- Workspaces ----

    private const string WorkspacesSeeded = "workspacesSeeded";

    /// <summary>Saved workspaces in their order. Rows that no longer parse are skipped, not fatal.</summary>
    public IReadOnlyList<Workspace> ReadWorkspaces()
    {
        using var connection = Open();
        using var command = connection.CreateCommand();
        command.CommandText = "SELECT json FROM workspaces ORDER BY position, id";
        using var reader = command.ExecuteReader();
        var workspaces = new List<Workspace>();
        while (reader.Read())
        {
            try
            {
                if (JsonSerializer.Deserialize(reader.GetString(0), SharedFileJson.Default.Workspace)?.Normalize() is { } workspace)
                    workspaces.Add(workspace);
            }
            catch (JsonException)
            {
                // A damaged row loses one workspace, never the list.
            }
        }
        return workspaces;
    }

    /// <summary>Replaces every workspace in one transaction, so create, rename, reorder and delete are atomic.</summary>
    public void SaveWorkspaces(IReadOnlyList<Workspace> workspaces)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        using (var clear = connection.CreateCommand())
        {
            clear.Transaction = transaction;
            clear.CommandText = "DELETE FROM workspaces";
            clear.ExecuteNonQuery();
        }
        using var insert = connection.CreateCommand();
        insert.Transaction = transaction;
        insert.CommandText = "INSERT INTO workspaces (id, position, json) VALUES ($id, $position, $json)";
        insert.Parameters.Add("$id", SqliteType.Text);
        insert.Parameters.Add("$position", SqliteType.Integer);
        insert.Parameters.Add("$json", SqliteType.Text);
        var seen = new HashSet<string>(StringComparer.Ordinal);
        for (int i = 0; i < workspaces.Count; i++)
        {
            if (workspaces[i].Normalize() is not { } workspace || !seen.Add(workspace.Id))
                throw new ArgumentException($"Workspace {i} is invalid or has a duplicate id.", nameof(workspaces));
            insert.Parameters["$id"].Value = workspace.Id;
            insert.Parameters["$position"].Value = i;
            insert.Parameters["$json"].Value = JsonSerializer.Serialize(workspace, SharedFileJson.Default.Workspace);
            insert.ExecuteNonQuery();
        }
        using (var seeded = connection.CreateCommand())
        {
            seeded.Transaction = transaction;
            seeded.CommandText = "INSERT INTO settings (key, value) VALUES ($key, '1') ON CONFLICT(key) DO UPDATE SET value = '1'";
            seeded.Parameters.AddWithValue("$key", WorkspacesSeeded);
            seeded.ExecuteNonQuery();
        }
        transaction.Commit();
    }

    /// <summary>The saved workspaces, or the defaults on first run. Deleting every workspace is respected later.</summary>
    public IReadOnlyList<Workspace> ReadOrSeedWorkspaces()
    {
        if (GetSetting(WorkspacesSeeded) is not null)
            return ReadWorkspaces();
        SaveWorkspaces(Workspace.Defaults);
        return ReadWorkspaces();
    }

    // ---- Command palette history ----

    private const int MaxHistory = 500;

    public void RecordCommand(string id, DateTimeOffset when)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        using var command = connection.CreateCommand();
        command.Transaction = transaction;
        command.CommandText = $"""
            INSERT INTO command_history (id, uses, last_used) VALUES ($id, 1, $when)
            ON CONFLICT(id) DO UPDATE SET uses = uses + 1, last_used = excluded.last_used;
            DELETE FROM command_history WHERE id NOT IN (SELECT id FROM command_history ORDER BY last_used DESC LIMIT {MaxHistory});
            """;
        command.Parameters.AddWithValue("$id", id);
        command.Parameters.AddWithValue("$when", when.ToUnixTimeMilliseconds());
        command.ExecuteNonQuery();
        transaction.Commit();
    }

    public IReadOnlyDictionary<string, CommandUse> ReadCommandHistory()
    {
        using var connection = Open();
        using var command = connection.CreateCommand();
        command.CommandText = "SELECT id, uses, last_used FROM command_history";
        using var reader = command.ExecuteReader();
        var history = new Dictionary<string, CommandUse>(StringComparer.Ordinal);
        while (reader.Read())
            history[reader.GetString(0)] = new CommandUse(reader.GetInt32(1), DateTimeOffset.FromUnixTimeMilliseconds(reader.GetInt64(2)));
        return history;
    }

    private SqliteConnection Open()
    {
        var connection = new SqliteConnection(_connectionString);
        connection.Open();
        return connection;
    }

    private void Execute(string sql, string key, object? value = null)
    {
        using var connection = Open();
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        command.Parameters.AddWithValue("$key", key);
        if (value is not null)
            command.Parameters.AddWithValue("$value", value);
        command.ExecuteNonQuery();
    }
}
