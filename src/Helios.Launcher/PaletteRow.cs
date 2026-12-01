using Helios.Library;
using Microsoft.UI.Xaml;

namespace Helios_Launcher;

/// <summary>One command palette result, shaped for compiled x:Bind (no reflection, trimming safe).</summary>
public sealed partial class PaletteRow(PaletteItem item)
{
    internal PaletteItem Item { get; } = item;

    public string Glyph => Item.Glyph;

    public string Title => Item.Title;

    public string Subtitle => Item.Subtitle ?? string.Empty;

    public Visibility SubtitleVisibility => string.IsNullOrEmpty(Item.Subtitle) ? Visibility.Collapsed : Visibility.Visible;

    public string Category => Item.Category switch
    {
        PaletteCategory.Workspace => "WORKSPACE",
        PaletteCategory.App => "APP",
        PaletteCategory.Game => "GAME",
        PaletteCategory.Command => "COMMAND",
        PaletteCategory.Setting => "SETTING",
        PaletteCategory.Plugin => "PLUGIN",
        PaletteCategory.Media => "MEDIA",
        PaletteCategory.Calculator => "MATH",
        PaletteCategory.File => "FILE",
        _ => "SYSTEM",
    };
}
