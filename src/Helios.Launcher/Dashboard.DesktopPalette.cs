using Helios.Library;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher;

/// <summary>
/// The desktop theme (Ink or Blue Space): the preset theme.json names, painted into the hub's surface brushes live.
/// App.xaml's dark brushes are Ink; choosing Blue Space here or in the shell retints them in place, the same way
/// <see cref="ApplyAccent"/> retints the accent brushes.
/// </summary>
public sealed partial class Dashboard
{
    private const string DesktopThemeLabel = "Desktop theme";

    /// <summary>Follows the preset theme.json names. Runs at startup and on every change on disk.</summary>
    private void AdoptDesktopPalette()
    {
        // A theme.json that cannot be read (mid-edit) is rejected by the shell, which keeps its theme: so does the hub.
        if (!ShellThemeFile.TryReadPresetName(ShellThemePath, out string? name))
            return;
        var palette = DesktopPalette.For(name);
        if (!ReferenceEquals(palette, DesktopPalette.Current))
            ApplyDesktopPalette(palette);
    }

    private void ChooseDesktopPalette(DesktopPalette palette)
    {
        if (ReferenceEquals(palette, DesktopPalette.Current))
            return;
        // The hub paints the preset only once theme.json holds it, so the hub and the shell never show different themes.
        if (ShellThemeFile.WritePreset(ShellThemePath, palette) == ShellThemeFile.PresetWrite.Failed)
        {
            Status.Text = $"Could not save {palette.Name} to theme.json; Helios Desktop and the hub keep their current theme.";
            return;
        }
        ApplyDesktopPalette(palette);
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
            SetBrush(dark, "HeliosCard", palette.GlassBase);
            SetBrush(dark, "HeliosChip", palette.Divider);
            SetBrush(dark, "HeliosIslandFill", palette.GlassBase);
            SetBrush(dark, "HeliosArtwork", palette.TileRest[..7]);
            SetBrush(dark, "HeliosMuted", palette.TextSecondary);
            SetBrush(dark, "HeliosWidgetEdge", palette.Hairline);
            SetBrush(dark, "HeliosWidgetEdgeHover", palette.HairlineHover);
            SetBrush(dark, "HeliosWidgetFill", palette.GlassBase);
            SetBrush(dark, "HeliosWidgetFillHover", palette.GlassLifted);
            SetBrush(dark, "HeliosNightFill", palette.GlassBase);
            if (dark.TryGetValue("HeliosShellPanel", out object? shell) && shell is AcrylicBrush acrylic)
            {
                acrylic.TintColor = TokenColor(palette.GlassElevated[..7]);
                acrylic.FallbackColor = TokenColor(palette.GlassElevated);
            }
            if (dark.TryGetValue("HeliosMediaScrim", out object? scrim) && scrim is LinearGradientBrush { GradientStops.Count: 2 } gradient)
            {
                // Over the cover-art wash: the glass, clearer at the top and dense where the controls are.
                var glass = TokenColor(palette.GlassBase[..7]);
                gradient.GradientStops[0].Color = ColorHelper.FromArgb(0xA6, glass.R, glass.G, glass.B);
                gradient.GradientStops[1].Color = ColorHelper.FromArgb(0xE0, glass.R, glass.G, glass.B);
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
        _appearanceRenderers.Add(() => RenderOptions(DesktopThemeLabel, buttons, DesktopPalette.Current));
        AppearanceRows.Children.Add(OptionGroup(DesktopThemeLabel, row));
    }
}
