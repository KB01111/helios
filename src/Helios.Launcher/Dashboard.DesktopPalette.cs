using Helios.Library;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher;

/// <summary>
/// The desktop palette from theme.json, painted into the hub's native brushes live.
/// </summary>
public sealed partial class Dashboard
{
    private const string DesktopThemeLabel = "Desktop theme";

    /// <summary>Follows the preset theme.json names. Runs at startup and on every change on disk.</summary>
    private bool AdoptDesktopPalette(out string? accent)
    {
        if (!ShellThemeFile.TryReadDesktopTheme(ShellThemePath, out var palette, out accent))
            return false;
        if (palette != DesktopPalette.Current)
            ApplyDesktopPalette(palette);
        return true;
    }

    private void ChooseDesktopPalette(DesktopPalette palette)
    {
        if (ReferenceEquals(palette, DesktopPalette.For(DesktopPalette.Current.Name)))
            return;
        // The hub paints the preset only once theme.json holds it, so the hub and the shell never show different themes.
        if (ShellThemeFile.WritePreset(ShellThemePath, palette) == ShellThemeFile.PresetWrite.Failed)
        {
            Status.Text = $"Could not save {palette.Name} to theme.json; Helios Desktop and the hub keep their current theme.";
            return;
        }
        if (!AdoptDesktopPalette(out _))
        {
            Status.Text = $"Could not load {palette.Name} from theme.json; the hub is keeping its current theme.";
            return;
        }
        PlayMenuSound(MenuCue.Confirm);
        if (_shellLink is { IsConnected: true } link)
            _ = SendToShellAsync(link.SendThemeChangedAsync);
    }

    private void ApplyDesktopPalette(DesktopPalette palette)
    {
        DesktopPalette.Current = palette;
        foreach (var dark in DarkDictionaries())
        {
            SetBrush(dark, "HeliosBase", palette.WallpaperTop);
            SetBrush(dark, "HeliosPanel", palette.GlassElevated);
            SetBrush(dark, "HeliosShellOutline", palette.HairlineHover);
            SetBrush(dark, "HeliosShellEdge", palette.Hairline);
            SetBrush(dark, "HeliosCard", palette.SurfaceMatte[..7]);
            SetBrush(dark, "HeliosChip", palette.Divider);
            SetBrush(dark, "HeliosIslandFill", palette.GlassBase);
            SetBrush(dark, "HeliosArtwork", palette.TileRest[..7]);
            SetBrush(dark, "HeliosMuted", palette.TextSecondary);
            SetBrush(dark, "HeliosTextPrimary", palette.TextPrimary);
            SetBrush(dark, "HeliosTextBody", palette.TextBody);
            SetBrush(dark, "HeliosWidgetEdge", palette.Hairline);
            SetBrush(dark, "HeliosWidgetEdgeHover", palette.HairlineHover);
            SetBrush(dark, "HeliosWidgetFill", palette.SurfaceMatte[..7]);
            SetBrush(dark, "HeliosWidgetFillHover", palette.MatteHover);
            SetBrush(dark, "HeliosNightFill", palette.SurfaceMatte[..7]);
            if (dark.TryGetValue("HeliosShellPanel", out object? shell) && shell is AcrylicBrush acrylic)
            {
                // The token's alpha is the panel's configured transparency: it becomes the acrylic's tint opacity, and
                // the fallback (transparency effects off) stays opaque.
                acrylic.TintColor = TokenColor(palette.GlassElevated[..7]);
                acrylic.TintOpacity = TokenColor(palette.GlassElevated).A / 255d;
                acrylic.FallbackColor = TokenColor(palette.GlassElevated[..7]);
            }
            if (dark.TryGetValue("HeliosGlassRim", out object? rim) && rim is LinearGradientBrush { GradientStops.Count: 2 } edge)
            {
                edge.GradientStops[0].Color = TokenColor(palette.Catchlight);
                edge.GradientStops[1].Color = TokenColor(palette.Hairline);
            }
            if (dark.TryGetValue("HeliosMediaScrim", out object? scrim) && scrim is LinearGradientBrush { GradientStops.Count: 2 } gradient)
            {
                // Use the matte surface hue under the media text, with the cover art visible through it.
                var matte = TokenColor(palette.SurfaceMatte[..7]);
                gradient.GradientStops[0].Color = ColorHelper.FromArgb(0xA6, matte.R, matte.G, matte.B);
                gradient.GradientStops[1].Color = ColorHelper.FromArgb(0xE0, matte.R, matte.G, matte.B);
            }
        }
        if (_ready)
        {
            // These copy theme brushes or ambient colors when they are drawn, so they are redrawn for the new preset.
            RenderWorkspaces();
            UpdateTabColors();
            RenderShellLayout();
            ApplyBackdrop(_pendingBackdrop);
            RenderAppearance();
        }

        static void SetBrush(ResourceDictionary dictionary, string key, string token)
        {
            if (dictionary.TryGetValue(key, out object? value) && value is SolidColorBrush brush)
                brush.Color = TokenColor(token);
        }
    }

    /// <summary>A theme.json color (<c>#RRGGBB</c> or <c>#RRGGBBAA</c>) as a XAML color.</summary>
    private static global::Windows.UI.Color TokenColor(string token)
    {
        var (r, g, b) = BlueSpaceTokens.Rgb(token);
        byte alpha = token.Length == 9
            ? byte.Parse(token.AsSpan(7, 2), System.Globalization.NumberStyles.HexNumber, System.Globalization.CultureInfo.InvariantCulture)
            : (byte)0xFF;
        return ColorHelper.FromArgb(alpha, r, g, b);
    }

    private void AddDesktopThemeRow()
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var buttons = new List<(DesktopPalette Value, Button Button)>();
        foreach (var palette in DesktopPalette.Presets)
        {
            var button = new Button { Content = palette.Name, Style = AppResources.Get<Style>("HeliosPill") };
            button.Click += (_, _) => ChooseDesktopPalette(palette);
            buttons.Add((palette, button));
            row.Children.Add(button);
        }
        _appearanceRenderers.Add(() => RenderOptions(DesktopThemeLabel, buttons, DesktopPalette.For(DesktopPalette.Current.Name)));
        AppearanceRows.Children.Add(OptionGroup(DesktopThemeLabel, row));
    }
}
