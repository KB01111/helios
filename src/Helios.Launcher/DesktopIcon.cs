using Helios.Library;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher;

/// <summary>A Home desktop icon: an app's own icon, or a glyph for a workspace's folder, website or command.</summary>
internal sealed partial class DesktopIcon(DesktopItem item)
{
    public DesktopItem Item { get; } = item;
    public GameEntry? App => Item.App;
    public string Title => Item.Title;
    public string Glyph => Item.Glyph;

    public ImageSource? Image => App is { } app ? Tile.LoadArtwork(app.Artwork, 116) : null;
    public Visibility GlyphVisibility => Image is null ? Visibility.Visible : Visibility.Collapsed;
    public double Opacity => App is { IsAvailable: false } ? .4 : 1;

    public string Tooltip => Item.Kind switch
    {
        DesktopItemKind.App => Item.Title,
        _ => $"{Item.Title}\n{Item.Item?.Target}",
    };

    public string AccessibleName => Item.Kind switch
    {
        DesktopItemKind.Folder => $"{Title}, folder",
        DesktopItemKind.Website => $"{Title}, website",
        DesktopItemKind.Command => $"{Title}, command",
        _ => App is { IsFavorite: true } ? $"{Title}, app, favorite" : $"{Title}, app",
    };
}
