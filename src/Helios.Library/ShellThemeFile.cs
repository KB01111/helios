using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Helios.Library;

/// <summary>
/// The hub's side of <c>theme.json</c>, the design-token file the GPUI desktop shell watches (native/crates/helios-theme
/// owns the full schema). The hub reads and writes only the accent tokens and leaves everything else in the file, so
/// hand edits and tokens this version does not know survive a round trip. Uses <see cref="JsonNode"/>, which needs no
/// reflection, so it stays Native AOT safe.
/// </summary>
public static class ShellThemeFile
{
    public const string FileName = "theme.json";
    private const int MaxBytes = 64 * 1024;

    /// <summary>The accent the shell writes into a new theme.json (helios-theme's <c>Colors::default</c>).</summary>
    public const string ShellDefaultAccent = "#3B82F6";

    /// <summary>The accent (<c>#RRGGBB</c>) in the file, or null when the file is missing, unreadable or has none.</summary>
    public static string? ReadAccent(string path)
    {
        if (Load(path) is not JsonObject root || root["color"] is not JsonObject color)
            return null;
        string? accent = color["accent"] is JsonValue value && value.TryGetValue(out string? text) ? text : null;
        // theme.json allows #RRGGBBAA; the hub's accent is opaque.
        if (accent is { Length: 9 })
            accent = accent[..7];
        return ConsoleTheme.TryParseColor(accent, out _) ? accent!.ToUpperInvariant() : null;
    }

    /// <summary>
    /// Writes <paramref name="accent"/> and the two tokens derived from it (a lighter <c>accentBright</c> and the
    /// <c>accentGlow</c> halo). Returns false when the accent is already that color or the file could not be updated; a file that does
    /// not parse is left alone rather than replaced, since someone may be editing it.
    /// </summary>
    public static bool WriteAccent(string path, string accent)
    {
        if (!ConsoleTheme.TryParseColor(accent, out var rgb))
            return false;
        accent = accent.ToUpperInvariant();
        JsonObject root;
        if (File.Exists(path))
        {
            if (Load(path) is not JsonObject existing)
                return false;
            root = existing;
        }
        else
        {
            root = new JsonObject { ["version"] = 1 };
        }
        if (root["color"] is not JsonObject color)
        {
            color = [];
            root["color"] = color;
        }
        // Same accent: nothing to do, and a hand-tuned accentBright or accentGlow is kept.
        if (Same(color["accent"], accent))
            return false;
        color["accent"] = accent;
        color["accentBright"] = Lighten(rgb, 0.35);
        color["accentGlow"] = accent + "47"; // 28 % alpha.
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            string temporary = path + ".tmp";
            File.WriteAllText(temporary, root.ToJsonString(new JsonSerializerOptions { WriteIndented = true }));
            File.Move(temporary, path, overwrite: true);
            return true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    /// <summary>Mixes the color toward white by <paramref name="amount"/> (0–1).</summary>
    public static string Lighten((byte R, byte G, byte B) color, double amount)
    {
        byte Mix(byte channel) => (byte)Math.Round(channel + (255 - channel) * amount);
        return string.Create(CultureInfo.InvariantCulture, $"#{Mix(color.R):X2}{Mix(color.G):X2}{Mix(color.B):X2}");
    }

    private static bool Same(JsonNode? node, string value) =>
        node is JsonValue v && v.TryGetValue(out string? text) && string.Equals(text, value, StringComparison.OrdinalIgnoreCase);

    private static JsonNode? Load(string path)
    {
        try
        {
            var info = new FileInfo(path);
            if (!info.Exists || info.Length > MaxBytes)
                return null;
            return JsonNode.Parse(File.ReadAllText(path), documentOptions: new JsonDocumentOptions { CommentHandling = JsonCommentHandling.Skip });
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            return null;
        }
    }
}
