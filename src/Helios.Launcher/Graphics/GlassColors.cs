using Helios.Library;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>Converts the library's Ink Glass colors for the compositor and XAML.</summary>
internal static class GlassColors
{
    internal static WinColor ToWin(this GlassColor color) => WinColor.FromArgb(color.A, color.R, color.G, color.B);

    internal static GlassColor ToGlass(this WinColor color) => new(color.A, color.R, color.G, color.B);
}
