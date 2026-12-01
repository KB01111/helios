using System.Diagnostics;
using System.Globalization;

namespace Helios.Library;

public enum PaletteCategory { Workspace, App, Game, Command, Setting, Plugin, Media, Calculator, File, System }

/// <summary>One thing the palette can do. The shell maps <see cref="Id"/> to an action.</summary>
/// <param name="Id">A stable id: a library id (<c>app:vscode</c>), <c>workspace:&lt;id&gt;</c>, a
/// <see cref="PaletteIds"/> command, <c>path:&lt;full path&gt;</c> or <c>calc:&lt;value&gt;</c>.</param>
/// <param name="Glyph">Segoe Fluent Icons glyph.</param>
/// <param name="Rank">Order among equal matches and for an empty query; higher comes first.</param>
public sealed record PaletteItem(
    string Id,
    string Title,
    string? Subtitle,
    PaletteCategory Category,
    string Glyph,
    IReadOnlyList<string>? Keywords = null,
    double Rank = 0);

public sealed record PaletteResult(PaletteItem Item, double Score);

public sealed record CommandUse(int Uses, DateTimeOffset LastUsed);

/// <summary>A source of palette items. Implementations must honor cancellation; slow ones are dropped.</summary>
public interface IPaletteProvider
{
    string Name { get; }

    /// <summary>Items that may match <paramref name="query"/>. The search ranks them; providers just filter cheaply.</summary>
    ValueTask<IReadOnlyList<PaletteItem>> QueryAsync(string query, CancellationToken cancellation);
}

/// <summary>A provider over a list the shell already has in memory (apps, workspaces, settings).</summary>
public sealed class ListProvider(string name, Func<IReadOnlyList<PaletteItem>> items) : IPaletteProvider
{
    public string Name => name;

    public ValueTask<IReadOnlyList<PaletteItem>> QueryAsync(string query, CancellationToken cancellation) => new(items());
}

/// <summary>Scores text against a query. Higher is better; null means no match.</summary>
public static class FuzzyMatcher
{
    public static double? Score(string query, string text)
    {
        if (query.Length == 0)
            return 0;
        if (text.Length == 0)
            return null;
        var compare = CultureInfo.InvariantCulture.CompareInfo;
        const CompareOptions options = CompareOptions.IgnoreCase | CompareOptions.IgnoreNonSpace;
        if (compare.Compare(query, text, options) == 0)
            return 1000;
        if (compare.IsPrefix(text, query, options))
            return 800 - Math.Min(100, text.Length - query.Length);
        int index = compare.IndexOf(text, query, options);
        if (index > 0 && !char.IsLetterOrDigit(text[index - 1]))
            return 650 - Math.Min(100, index);
        if (Acronym(text).StartsWith(query, StringComparison.OrdinalIgnoreCase) && query.Length > 1)
            return 550;
        if (index > 0)
            return 400 - Math.Min(100, index);
        return Subsequence(query, text);
    }

    private static string Acronym(string text)
    {
        var letters = new System.Text.StringBuilder();
        bool start = true;
        foreach (char c in text)
        {
            if (char.IsLetterOrDigit(c))
            {
                if (start || char.IsUpper(c))
                    letters.Append(c);
                start = false;
            }
            else
            {
                start = true;
            }
        }
        return letters.ToString();
    }

    /// <summary>Every query character appears in order. Runs and word starts score higher; gaps cost.</summary>
    private static double? Subsequence(string query, string text)
    {
        double score = 100;
        int position = 0;
        int previous = -2;
        foreach (char wanted in query)
        {
            char lower = char.ToLowerInvariant(wanted);
            int found = -1;
            for (int i = position; i < text.Length; i++)
            {
                if (char.ToLowerInvariant(text[i]) == lower)
                {
                    found = i;
                    break;
                }
            }
            if (found < 0)
                return null;
            if (found == previous + 1)
                score += 15;
            else if (found == 0 || !char.IsLetterOrDigit(text[found - 1]))
                score += 10;
            else
                score -= Math.Min(20, found - position);
            previous = found;
            position = found + 1;
        }
        return score;
    }
}

/// <summary>
/// Runs every provider at once, waits at most <see cref="ProviderDeadline"/> for each, ranks the union and boosts what
/// the user picks often and recently. Cancelling (a new keystroke) abandons the whole search.
/// </summary>
public sealed class PaletteSearch(IEnumerable<IPaletteProvider> providers, Func<IReadOnlyDictionary<string, CommandUse>> history)
{
    private readonly IPaletteProvider[] _providers = providers.ToArray();

    public TimeSpan ProviderDeadline { get; init; } = TimeSpan.FromMilliseconds(150);

    /// <summary>Called when a provider throws or misses its deadline, for diagnostics.</summary>
    public Action<string, Exception?>? ProviderFailed { get; init; }

    public async Task<IReadOnlyList<PaletteResult>> SearchAsync(string query, int limit, CancellationToken cancellation, DateTimeOffset? now = null)
    {
        query = query.Trim();
        var tasks = _providers.Select(provider => QueryOne(provider, query, cancellation)).ToArray();
        var batches = await Task.WhenAll(tasks).ConfigureAwait(false);
        cancellation.ThrowIfCancellationRequested();

        var uses = history();
        var clock = now ?? DateTimeOffset.UtcNow;
        var best = new Dictionary<string, PaletteResult>(StringComparer.Ordinal);
        foreach (var item in batches.SelectMany(batch => batch))
        {
            double? match = Match(query, item);
            if (match is not { } score)
                continue;
            if (uses.TryGetValue(item.Id, out var use))
                score += Boost(use, clock, query.Length == 0);
            score += item.Rank;
            if (!best.TryGetValue(item.Id, out var existing) || existing.Score < score)
                best[item.Id] = new PaletteResult(item, score);
        }
        return best.Values
            .OrderByDescending(result => result.Score)
            .ThenBy(result => result.Item.Title, StringComparer.CurrentCultureIgnoreCase)
            .Take(limit)
            .ToArray();
    }

    private static double? Match(string query, PaletteItem item)
    {
        // Calculator and path results are already specific to the query.
        if (item.Category is PaletteCategory.Calculator or PaletteCategory.File)
            return 900;
        double? best = FuzzyMatcher.Score(query, item.Title);
        foreach (string keyword in item.Keywords ?? [])
        {
            if (FuzzyMatcher.Score(query, keyword) is { } score && (best is null || score * .8 > best))
                best = score * .8;
        }
        return best;
    }

    /// <summary>Frequency counts slowly, recency fades over about a week. An empty query is ordered by history.</summary>
    private static double Boost(CommandUse use, DateTimeOffset now, bool emptyQuery)
    {
        double days = Math.Max(0, (now - use.LastUsed).TotalDays);
        double boost = 40 * Math.Log2(1 + use.Uses) + 120 * Math.Exp(-days / 7);
        return emptyQuery ? boost * 4 : boost;
    }

    private async Task<IReadOnlyList<PaletteItem>> QueryOne(IPaletteProvider provider, string query, CancellationToken cancellation)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        deadline.CancelAfter(ProviderDeadline);
        try
        {
            var work = provider.QueryAsync(query, deadline.Token).AsTask();
            var finished = await Task.WhenAny(work, Task.Delay(Timeout.Infinite, deadline.Token)).ConfigureAwait(false);
            if (finished == work)
                return await work.ConfigureAwait(false);
            if (!cancellation.IsCancellationRequested)
                ProviderFailed?.Invoke(provider.Name, null);
            return [];
        }
        catch (OperationCanceledException)
        {
            if (!cancellation.IsCancellationRequested)
                ProviderFailed?.Invoke(provider.Name, null);
            return [];
        }
        catch (Exception error)
        {
            // One broken provider (a plugin, a damaged folder) must never break the palette.
            ProviderFailed?.Invoke(provider.Name, error);
            return [];
        }
    }
}

/// <summary>Arithmetic for the palette: + - * / % ^, parentheses, pi, e and a few functions. No code is evaluated.</summary>
public sealed class CalculatorProvider : IPaletteProvider
{
    public string Name => "Calculator";

    public ValueTask<IReadOnlyList<PaletteItem>> QueryAsync(string query, CancellationToken cancellation)
    {
        string expression = query.StartsWith('=') ? query[1..] : query;
        if (!LooksLikeMath(expression) || Calculator.TryEvaluate(expression) is not { } value)
            return new([]);
        string text = Calculator.Format(value);
        return new([new PaletteItem("calc:" + text, text, $"{expression.Trim()} · Enter copies the result", PaletteCategory.Calculator, "\uE8EF")]);
    }

    private static bool LooksLikeMath(string text) =>
        text.Any(char.IsDigit) && text.Length <= 200
        && (text.IndexOfAny(['+', '-', '*', '/', '%', '^', '(']) >= 0 || text.Contains("sqrt", StringComparison.OrdinalIgnoreCase));
}

public static class Calculator
{
    public static double? TryEvaluate(string text)
    {
        var parser = new Parser(text);
        try
        {
            double value = parser.Expression();
            parser.SkipSpace();
            return parser.AtEnd && double.IsFinite(value) ? value : null;
        }
        catch (FormatException)
        {
            return null;
        }
    }

    public static string Format(double value) =>
        Math.Abs(value) is >= 1e15 or (< 1e-6 and > 0)
            ? value.ToString("G10", CultureInfo.InvariantCulture)
            : Math.Round(value, 10).ToString("0.##########", CultureInfo.InvariantCulture);

    private ref struct Parser(string text)
    {
        private readonly string _text = text;
        private int _position;
        private int _depth;

        public readonly bool AtEnd => _position >= _text.Length;

        public void SkipSpace()
        {
            while (!AtEnd && char.IsWhiteSpace(_text[_position]))
                _position++;
        }

        private bool Take(char c)
        {
            SkipSpace();
            if (AtEnd || _text[_position] != c)
                return false;
            _position++;
            return true;
        }

        public double Expression()
        {
            if (++_depth > 64)
                throw new FormatException("too deep");
            double value = Term();
            while (true)
            {
                if (Take('+'))
                    value += Term();
                else if (Take('-'))
                    value -= Term();
                else
                    break;
            }
            _depth--;
            return value;
        }

        private double Term()
        {
            double value = Power();
            while (true)
            {
                if (Take('*') || Take('×'))
                    value *= Power();
                else if (Take('/') || Take('÷'))
                {
                    double divisor = Power();
                    if (divisor == 0)
                        throw new FormatException("division by zero");
                    value /= divisor;
                }
                else if (Take('%'))
                    value %= Power();
                else
                    break;
            }
            return value;
        }

        private double Power()
        {
            double value = Unary();
            // Right associative: 2^3^2 = 2^9.
            return Take('^') ? Math.Pow(value, Power()) : value;
        }

        private double Unary()
        {
            if (Take('-'))
                return -Unary();
            if (Take('+'))
                return Unary();
            return Primary();
        }

        private double Primary()
        {
            SkipSpace();
            if (Take('('))
            {
                double value = Expression();
                if (!Take(')'))
                    throw new FormatException("missing )");
                return value;
            }
            int start = _position;
            if (!AtEnd && char.IsLetter(_text[_position]))
            {
                while (!AtEnd && char.IsLetter(_text[_position]))
                    _position++;
                string name = _text[start.._position].ToLowerInvariant();
                switch (name)
                {
                    case "pi": return Math.PI;
                    case "e": return Math.E;
                }
                if (!Take('('))
                    throw new FormatException("unknown name");
                double argument = Expression();
                if (!Take(')'))
                    throw new FormatException("missing )");
                return name switch
                {
                    "sqrt" when argument >= 0 => Math.Sqrt(argument),
                    "abs" => Math.Abs(argument),
                    "round" => Math.Round(argument),
                    "floor" => Math.Floor(argument),
                    "ceil" => Math.Ceiling(argument),
                    "sin" => Math.Sin(argument),
                    "cos" => Math.Cos(argument),
                    "tan" => Math.Tan(argument),
                    "ln" when argument > 0 => Math.Log(argument),
                    "log" when argument > 0 => Math.Log10(argument),
                    _ => throw new FormatException("unknown function"),
                };
            }
            while (!AtEnd && (char.IsDigit(_text[_position]) || _text[_position] is '.' or '_'))
                _position++;
            string number = _text[start.._position].Replace("_", string.Empty, StringComparison.Ordinal);
            if (!double.TryParse(number, NumberStyles.AllowDecimalPoint, CultureInfo.InvariantCulture, out double result))
                throw new FormatException("expected a number");
            return result;
        }
    }
}

/// <summary>
/// Typing a path (<c>C:\src\</c>, <c>~\Documents</c>, <c>%USERPROFILE%\Downloads</c>) lists that folder's entries
/// matching what follows the last separator. One directory, at most 200 entries, cancellable: never a disk crawl.
/// </summary>
public sealed class PathProvider : IPaletteProvider
{
    private const int MaxEntries = 200;

    public string Name => "Files";

    public ValueTask<IReadOnlyList<PaletteItem>> QueryAsync(string query, CancellationToken cancellation)
    {
        if (Expand(query) is not { } path)
            return new([]);
        return new(Task.Run(() => List(path, cancellation), cancellation));
    }

    public static string? Expand(string query)
    {
        string text = query.Trim().Trim('"');
        if (text.StartsWith('~'))
            text = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile) + text[1..];
        if (text.Contains('%'))
            text = Environment.ExpandEnvironmentVariables(text);
        bool drive = text.Length >= 2 && char.IsAsciiLetter(text[0]) && text[1] == ':';
        return drive && !text.StartsWith(@"\\", StringComparison.Ordinal) ? text : null;
    }

    private static IReadOnlyList<PaletteItem> List(string path, CancellationToken cancellation)
    {
        var results = new List<PaletteItem>();
        string folder;
        string filter;
        if (path.EndsWith('\\') || path.EndsWith('/') || path.Length == 2)
            (folder, filter) = (path.Length == 2 ? path + "\\" : path, string.Empty);
        else
            (folder, filter) = (Path.GetDirectoryName(path) ?? path, Path.GetFileName(path));
        if (Directory.Exists(path) && filter.Length > 0)
            results.Add(Entry(path, isFolder: true, rank: 50));
        else if (File.Exists(path))
            results.Add(Entry(path, isFolder: false, rank: 50));
        try
        {
            var options = new EnumerationOptions { IgnoreInaccessible = true, AttributesToSkip = FileAttributes.Hidden | FileAttributes.System };
            int seen = 0;
            foreach (string entry in Directory.EnumerateFileSystemEntries(folder, "*", options))
            {
                cancellation.ThrowIfCancellationRequested();
                if (++seen > MaxEntries)
                    break;
                string name = Path.GetFileName(entry);
                if (filter.Length > 0 && FuzzyMatcher.Score(filter, name) is null)
                    continue;
                bool isFolder = Directory.Exists(entry);
                results.Add(Entry(entry, isFolder, (FuzzyMatcher.Score(filter, name) ?? 0) / 100 + (isFolder ? 1 : 0)));
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            Debug.WriteLine(error.Message);
        }
        return results;
    }

    private static PaletteItem Entry(string path, bool isFolder, double rank) =>
        new("path:" + path, Path.GetFileName(path.TrimEnd('\\', '/')) is { Length: > 0 } name ? name : path,
            path, PaletteCategory.File, isFolder ? "\uE8B7" : "\uE8A5", Rank: rank);
}
