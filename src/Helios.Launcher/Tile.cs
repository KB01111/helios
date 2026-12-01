using System.Numerics;
using Helios.Library;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;

namespace Helios_Launcher;

/// <summary>Size, shape and corners for a set of tiles, derived from the console theme.</summary>
internal sealed record TileStyle(double Width, double Height, double Corner, TileShape Shape)
{
    internal static TileStyle For(ConsoleTheme theme, HomeLayout layout)
    {
        var (width, height) = TileMetrics.Size(layout, theme.Shape);
        return new TileStyle(width, height, TileMetrics.CornerRadius(theme.Corners), theme.Shape);
    }
}

internal sealed partial class Tile(GameEntry game, TileStyle style)
{
    public GameEntry Game { get; } = game;
    internal TileStyle Style { get; } = style;
    public string Title => Game.Title;
    public string Subtitle => Game.IsAvailable ? SourceLabel(Game.Source) : $"{SourceLabel(Game.Source)} · Unavailable";
    public string AccessibleName => Game.IsFavorite ? $"{Title}, favorite, {Subtitle}" : $"{Title}, {Subtitle}";
    public string Initials => string.Concat(Title.Split(' ', StringSplitOptions.RemoveEmptyEntries).Take(2).Select(part => part[0])).ToUpperInvariant();

    public double TileWidth => Style.Width;
    public double TileHeight => Style.Height;
    public CornerRadius Corner => new(Style.Corner);
    public Vector3 Center => new((float)Style.Width / 2, (float)Style.Height / 2, 0);
    public double TitleSize => Style.Width < 200 ? 14 : 16;

    // Portrait themes use Steam's 600x900 cover when the client cached one.
    public ImageSource? Image => LoadArtwork(
        Style.Shape == TileShape.Portrait && Game.Source == GameSource.Steam ? CoverFor(Game) ?? Game.Artwork : Game.Artwork,
        (int)Math.Ceiling(Style.Width * 1.1));

    /// <summary>Store logos and app icons are square, transparent icons, not scenery.</summary>
    internal bool IsIcon => Game.Source is GameSource.Windows or GameSource.App;

    // Icons are shown whole above the title instead of being cropped.
    public Stretch ArtStretch => IsIcon ? Stretch.Uniform : Stretch.UniformToFill;

    public Thickness ArtMargin
    {
        get
        {
            if (!IsIcon)
                return new Thickness(0);
            double box = Math.Min(Style.Width * 0.45, Style.Height * 0.5);
            double side = (Style.Width - box) / 2;
            double top = Math.Max(8, (Style.Height - 44 - box) / 2);
            return new Thickness(side, top, side, Math.Max(0, Style.Height - top - box));
        }
    }

    // The initials are only a fallback for games without art; transparent logos would otherwise show them through.
    public Visibility InitialsVisibility => Image is null ? Visibility.Visible : Visibility.Collapsed;
    public Visibility FavoriteBadge => Game.IsFavorite ? Visibility.Visible : Visibility.Collapsed;
    public double ArtOpacity => Game.IsAvailable ? 1 : .4;

    internal static string SourceLabel(GameSource source) => source switch
    {
        GameSource.Steam => "Steam",
        GameSource.Windows => "Xbox & Store",
        GameSource.App => "App",
        _ => "Manual",
    };

    internal static string LastPlayed(DateTimeOffset? date, bool app = false)
    {
        string verb = app ? "Opened" : "Played";
        if (date is not { } value)
            return app ? "Not opened from Helios yet" : "Not played yet";
        var age = DateTimeOffset.UtcNow - value;
        return age.TotalMinutes < 2 ? $"{verb} just now"
            : age.TotalHours < 1 ? $"{verb} {(int)age.TotalMinutes} minutes ago"
            : age.TotalHours < 2 ? $"{verb} an hour ago"
            : age.TotalDays < 1 ? $"{verb} {(int)age.TotalHours} hours ago"
            : age.TotalDays < 2 ? $"{verb} yesterday"
            : age.TotalDays < 30 ? $"{verb} {(int)age.TotalDays} days ago"
            : $"{verb} {value.ToLocalTime():d}";
    }

    private static readonly Dictionary<string, string?> Covers = [];

    private static string? CoverFor(GameEntry game)
    {
        if (game.Artwork is not { } artwork)
            return null;
        if (!Covers.TryGetValue(artwork, out string? cover))
            Covers[artwork] = cover = SteamLibrary.FindCover(artwork, game.Target);
        return cover;
    }

    // Decoded bitmaps are shared across views so focus changes and library refreshes never re-decode artwork.
    private static readonly Dictionary<(string Path, int Width), BitmapImage> Cache = [];
    private static readonly Queue<(string Path, int Width)> Order = new();
    private const int CacheLimit = 320;

    internal static BitmapImage? LoadArtwork(string? path, int width)
    {
        if (path is null)
            return null;
        if (Cache.TryGetValue((path, width), out var cached))
            return cached;
        if (!Uri.TryCreate(path, UriKind.Absolute, out Uri? uri) || !uri.IsFile || uri.IsUnc || !File.Exists(path))
            return null;
        var image = new BitmapImage { DecodePixelWidth = width, DecodePixelType = DecodePixelType.Logical, UriSource = uri };
        Cache[(path, width)] = image;
        Order.Enqueue((path, width));
        if (Order.Count > CacheLimit)
            Cache.Remove(Order.Dequeue());
        return image;
    }

    /// <summary>Drops cached bitmaps that are not on screen, so Helios stays small while a game runs.</summary>
    internal static void TrimCache()
    {
        Cache.Clear();
        Order.Clear();
    }
}
