using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Helios.Library;

/// <summary>
/// The hub's side of <c>theme.json</c>, the design-token file the GPUI desktop shell watches (native/crates/helios-theme
/// owns the full schema). The hub reads the shared palette and writes only the preset and accent settings.
/// Uses <see cref="JsonNode"/>, which needs no
/// reflection, so it stays Native AOT safe.
/// </summary>
public static class ShellThemeFile
{
    public const string FileName = "theme.json";
    private const int MaxBytes = 64 * 1024;
    private static readonly Lazy<JsonElement> ThemeRules = new(() =>
    {
        using var schema = typeof(ShellThemeFile).Assembly.GetManifestResourceStream("Helios.ThemeSchema")!;
        using var document = JsonDocument.Parse(schema);
        return document.RootElement.GetProperty("properties").Clone();
    });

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
        using var held = Lock(path);
        if (held is null)
            return false;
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
        return Save(path, root);
    }

    private static bool Save(string path, JsonObject root)
    {
        try
        {
            // A bare file name has no folder to create; it is written to the current one.
            if (Path.GetDirectoryName(Path.GetFullPath(path)) is { Length: > 0 } folder)
                Directory.CreateDirectory(folder);
            // The process id keeps the hub and the shell out of each other's temporary file.
            string temporary = $"{path}.{Environment.ProcessId}.tmp";
            string text = root.ToJsonString(new JsonSerializerOptions { WriteIndented = true });
            // A file over the limit would be saved and then refused by the shell (and by Load below): keep the old one.
            if (System.Text.Encoding.UTF8.GetByteCount(text) > MaxBytes)
                return false;
            File.WriteAllText(temporary, text);
            File.Move(temporary, path, overwrite: true);
            return true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return false;
        }
    }

    /// <summary>The preset theme.json names (<see cref="DesktopPalette.For"/> resolves it), or null without a file or name.</summary>
    public static string? ReadPresetName(string path) => TryReadPresetName(path, out string? name) ? name : null;

    /// <summary>
    /// The preset theme.json names, telling a file with no name (or no file: the shell's default applies, <paramref name="name"/> is
    /// null) from one that cannot be read. False for the latter: the shell keeps its current theme then, so the hub should too.
    /// </summary>
    public static bool TryReadPresetName(string path, out string? name)
    {
        name = null;
        if (!File.Exists(path))
            return true;
        if (Load(path) is not JsonObject root)
            return false;
        name = root["name"] is JsonValue value && value.TryGetValue(out string? text) ? text : null;
        return true;
    }

    /// <summary>Reads the preset and its color overrides. An unreadable or invalid palette leaves the last good one in use.</summary>
    public static bool TryReadDesktopTheme(string path, out DesktopPalette palette, out string? accent)
    {
        palette = DesktopPalette.PixelPerch;
        accent = null;
        try
        {
            using var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            byte[] bytes = new byte[MaxBytes + 1];
            int length = file.ReadAtLeast(bytes, bytes.Length, false);
            if (length > MaxBytes)
                return false;
            ReadOnlySpan<byte> bom = "\uFEFF"u8;
            int start = bytes.AsSpan(0, length).StartsWith(bom) ? bom.Length : 0;
            using var document = JsonDocument.Parse(bytes.AsMemory(start, length - start));
            var root = document.RootElement;
            if (!ValidObject(root, ThemeRules.Value))
                return false;
            var defaults = DesktopPalette.For(root.TryGetProperty("name", out var name) ? name.GetString() : null);
            if (!root.TryGetProperty("color", out var colors))
            {
                palette = defaults;
                return true;
            }
            if (colors.TryGetProperty("accent", out var value))
                accent = value.GetString()![..7].ToUpperInvariant();
            string Token(string key, string fallback) =>
                colors.TryGetProperty(key, out var token) ? token.GetString()!.ToUpperInvariant() : fallback;
            palette = defaults with
            {
                SurfaceMatte = Token("surfaceMatte", defaults.SurfaceMatte),
                GlassBase = Token("glassBase", defaults.GlassBase),
                GlassElevated = Token("glassElevated", defaults.GlassElevated),
                TileRest = Token("tileRest", defaults.TileRest),
                Hairline = Token("hairline", defaults.Hairline),
                HairlineHover = Token("hairlineHover", defaults.HairlineHover),
                Divider = Token("divider", defaults.Divider),
                Catchlight = Token("catchlight", defaults.Catchlight),
                Shadow = Token("shadow", defaults.Shadow),
                TextPrimary = Token("textPrimary", defaults.TextPrimary),
                TextSecondary = Token("textSecondary", defaults.TextSecondary),
                TextBody = Token("textBody", defaults.TextBody),
                WallpaperTop = Token("wallpaperTop", defaults.WallpaperTop),
                WallpaperBottom = Token("wallpaperBottom", defaults.WallpaperBottom),
                Nebula = Token("nebula", defaults.Nebula),
            };
            return true;
        }
        catch (Exception error) when (error is FileNotFoundException or DirectoryNotFoundException)
        {
            return true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            return false;
        }
    }

    // Use the shared schema for names and types. Like helios-theme, omitted tokens inherit from the preset
    // and numeric sizes outside the layout ranges remain valid (the Rust renderer clamps them).
    private static bool ValidObject(JsonElement value, JsonElement rules)
    {
        if (value.ValueKind != JsonValueKind.Object)
            return false;
        foreach (var field in value.EnumerateObject())
        {
            if (!rules.TryGetProperty(field.Name, out var rule) || !ValidValue(field.Value, rule))
                return false;
        }
        return true;
    }

    private static bool ValidValue(JsonElement value, JsonElement rule)
    {
        if (rule.TryGetProperty("$ref", out var reference))
            return reference.GetString() switch
            {
                "#/$defs/color" => value.ValueKind == JsonValueKind.String && IsColorText(value.GetString()),
                "#/$defs/size" => FiniteNumber(value),
                _ => false,
            };
        return rule.GetProperty("type").GetString() switch
        {
            "object" => ValidObject(value, rule.GetProperty("properties")),
            "string" => value.ValueKind == JsonValueKind.String,
            "number" => FiniteNumber(value),
            "integer" => value.ValueKind == JsonValueKind.Number && value.TryGetUInt32(out uint version)
                && version <= rule.GetProperty("default").GetUInt32(),
            _ => false,
        };
    }

    private static bool FiniteNumber(JsonElement value) =>
        value.ValueKind == JsonValueKind.Number && value.TryGetDouble(out double number) && double.IsFinite(number);
    /// <summary>What <see cref="WritePreset"/> did.</summary>
    public enum PresetWrite
    {
        /// <summary>The file already holds that preset with nothing else to drop.</summary>
        Unchanged,
        Saved,
        /// <summary>The file was left as it was: it does not parse, would not stay valid, would be too large, or could not be written.</summary>
        Failed,
    }

    /// <summary>
    /// Switches theme.json to <paramref name="palette"/>, as the shell's <c>Theme::write_preset</c> does: the name
    /// changes and every color token except the accent ones is dropped, so the preset's surfaces show through. Fonts,
    /// sizes and the accent stay. Returns false when it is already that preset or the file could not be updated; a
    /// file that does not parse is left alone.
    /// </summary>
    public static PresetWrite WritePreset(string path, DesktopPalette palette)
    {
        using var held = Lock(path);
        if (held is null)
            return PresetWrite.Failed;
        JsonObject root;
        if (File.Exists(path))
        {
            if (Load(path) is not JsonObject existing)
                return PresetWrite.Failed;
            root = existing;
        }
        else
        {
            root = new JsonObject { ["version"] = 1 };
        }
        bool keptColors = root["color"] is not JsonObject color || color.All(token => AccentTokens.Contains(token.Key));
        if (Same(root["name"], palette.Name) && keptColors)
            return PresetWrite.Unchanged;
        root["name"] = palette.Name;
        if (root["color"] is JsonObject colors)
        {
            foreach (string token in colors.Select(pair => pair.Key).Where(key => !AccentTokens.Contains(key)).ToList())
                colors.Remove(token);
            // The shell rejects a theme with an accent it cannot read and keeps its old one, as helios-theme's own
            // preset writer refuses to save it: say it failed rather than paint a preset the shell never shows.
            if (AccentTokens.Any(token => colors[token] is { } node && !IsColorToken(node)))
                return PresetWrite.Failed;
        }
        return Save(path, root) ? PresetWrite.Saved : PresetWrite.Failed;
    }

    /// <summary>A color theme.json accepts: <c>#RRGGBB</c> or <c>#RRGGBBAA</c>.</summary>
    private static bool IsColorToken(JsonNode node) =>
        node is JsonValue value && value.TryGetValue(out string? text) && IsColorText(text);

    private static bool IsColorText(string? text) =>
        text is { Length: 7 or 9 } && text[0] == '#' && text.AsSpan(1).IndexOfAnyExcept("0123456789abcdefABCDEF".AsSpan()) < 0;

    /// <summary>
    /// Opens <c>theme.json.lock</c> for exclusive use while the file is read, changed and written back. The shell's
    /// <c>helios-theme</c> opens the same file the same way, so an accent saved here and a preset switched in the shell
    /// at the same moment cannot overwrite each other's change. Null when the other side held it for too long or the
    /// folder cannot be written.
    /// </summary>
    private static FileStream? Lock(string path)
    {
        string lockPath = path + ".lock";
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
        while (true)
        {
            try
            {
                if (Path.GetDirectoryName(Path.GetFullPath(lockPath)) is { Length: > 0 } folder)
                    Directory.CreateDirectory(folder);
                return new FileStream(lockPath, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
            }
            catch (IOException) when (DateTime.UtcNow < deadline)
            {
                Thread.Sleep(15);
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
            {
                return null;
            }
        }
    }

    private static readonly string[] AccentTokens = ["accent", "accentBright", "accentGlow"];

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
