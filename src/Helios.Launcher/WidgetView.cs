using System.Numerics;
using Helios.Plugin.Client;
using Helios_Launcher.Graphics;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher;

/// <summary>
/// Turns a plugin's declarative widget into Helios controls. The shell owns every pixel: plugins describe nodes, and
/// this maps each kind to the design system (pills, cards, muted and accent text) and animates it with
/// <see cref="Motion"/>. Plugins never draw and never run frame loops.
/// </summary>
internal static class WidgetView
{
    /// <param name="invoke">Runs a node's action (a command id of the same plugin).</param>
    internal static FrameworkElement Build(Widget widget, bool compact, Action<string> invoke)
    {
        var elements = new FrameworkElement[widget.Nodes.Count];
        var panels = new Panel?[widget.Nodes.Count];
        for (int i = 0; i < widget.Nodes.Count; i++)
        {
            var node = widget.Nodes[i];
            var (element, panel) = Create(node, compact, invoke);
            elements[i] = element;
            panels[i] = panel;
            // Helios Core validated the tree: parents come first and are containers.
            if (node.Parent is { } parent && panels[parent] is { } container)
                container.Children.Add(element);
        }
        var root = elements[0];
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(root, widget.Title);
        return root;
    }

    private static (FrameworkElement Element, Panel? Panel) Create(WidgetNode node, bool compact, Action<string> invoke)
    {
        switch (node.Kind)
        {
            case NodeKind.Row:
            case NodeKind.Column:
            case NodeKind.List:
            {
                var stack = new StackPanel
                {
                    Orientation = node.Kind == NodeKind.Row ? Orientation.Horizontal : Orientation.Vertical,
                    Spacing = node.Kind == NodeKind.Row ? (compact ? 8 : 10) : 6,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                return (stack, stack);
            }
            case NodeKind.Card:
            {
                var inner = new StackPanel { Spacing = 10 };
                // The same edge-lit glass as the desktop's own widgets, so plugin cards sit in the column as equals.
                var card = new Border
                {
                    Child = inner,
                    Padding = new Thickness(18, 14, 18, 16),
                    CornerRadius = new CornerRadius(20),
                    Background = Brush("HeliosWidgetFill"),
                    BorderBrush = Brush("HeliosWidgetEdge"),
                    BorderThickness = new Thickness(1),
                    MinWidth = 260,
                };
                return (card, inner);
            }
            case NodeKind.Expander:
            {
                var inner = new StackPanel { Spacing = 8 };
                var expander = new Expander { Header = node.Text ?? string.Empty, Content = inner, HorizontalAlignment = HorizontalAlignment.Stretch };
                return (expander, inner);
            }
            case NodeKind.Text:
                return (Text(node, compact), null);
            case NodeKind.Icon:
                return (new FontIcon { Glyph = Glyph(node.Icon), FontSize = compact ? 14 : 16, VerticalAlignment = VerticalAlignment.Center, Foreground = Emphasis(node.Emphasis) }, null);
            case NodeKind.Progress:
                return (new ProgressBar
                {
                    Minimum = 0,
                    Maximum = 1,
                    Value = node.Value ?? 0,
                    Width = compact ? 56 : 220,
                    VerticalAlignment = VerticalAlignment.Center,
                }, null);
            case NodeKind.Slider:
            {
                var slider = new Slider { Minimum = 0, Maximum = 1, StepFrequency = .01, Value = node.Value ?? 0, Width = compact ? 96 : 220 };
                if (node.Action is { } action)
                    slider.PointerCaptureLost += (_, _) => invoke(action);
                return (slider, null);
            }
            case NodeKind.Button:
            {
                var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                if (node.Icon is not null)
                    content.Children.Add(new FontIcon { Glyph = Glyph(node.Icon), FontSize = 13 });
                if (node.Text is { Length: > 0 } label && !(compact && node.Icon is not null))
                    content.Children.Add(new TextBlock { Text = label });
                var button = new Button
                {
                    Content = content,
                    Style = AppResources.Get<Style>(node.Emphasis == Helios.Plugin.Client.Emphasis.Accent ? "HeliosAccentPill" : "HeliosPill"),
                    Padding = compact ? new Thickness(10, 6, 10, 6) : new Thickness(16, 9, 16, 9),
                    MinHeight = compact ? 32 : 40,
                };
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, node.Text ?? node.Action ?? "Action");
                if (node.Action is { } action)
                    button.Click += (_, _) =>
                    {
                        Motion.SpringScale(button, .94f);
                        Motion.After(120, () => Motion.SpringScale(button, 1f));
                        invoke(action);
                    };
                else
                    button.IsEnabled = false;
                return (button, null);
            }
            case NodeKind.Notification:
            {
                var text = Text(node, compact);
                var badge = new Border
                {
                    Child = text,
                    Padding = new Thickness(12, 6, 12, 6),
                    CornerRadius = new CornerRadius(14),
                    BorderThickness = new Thickness(1),
                    BorderBrush = Brush("HeliosAccent"),
                };
                return (badge, null);
            }
            default:
                return (new Border(), null);
        }
    }

    private static TextBlock Text(WidgetNode node, bool compact) => new()
    {
        Text = node.Text ?? string.Empty,
        FontSize = compact ? 14 : node.Emphasis == Helios.Plugin.Client.Emphasis.Strong ? 20 : 14,
        FontWeight = node.Emphasis is Helios.Plugin.Client.Emphasis.Strong or Helios.Plugin.Client.Emphasis.Accent
            ? Microsoft.UI.Text.FontWeights.SemiBold : Microsoft.UI.Text.FontWeights.Normal,
        Foreground = Emphasis(node.Emphasis),
        TextTrimming = TextTrimming.CharacterEllipsis,
        VerticalAlignment = VerticalAlignment.Center,
    };

    private static Brush Emphasis(Helios.Plugin.Client.Emphasis emphasis) => emphasis switch
    {
        Helios.Plugin.Client.Emphasis.Muted => Brush("HeliosMuted"),
        Helios.Plugin.Client.Emphasis.Accent => Brush("HeliosAccent"),
        _ => Brush("TextFillColorPrimaryBrush"),
    };

    private static Brush Brush(string key) => AppResources.Get<Brush>(key);

    /// <summary>Named Segoe Fluent Icons, a single glyph character, or a hex code point such as "E768".</summary>
    internal static string Glyph(string? name) => name switch
    {
        null or "" => "",
        "Timer" => "",
        "Play" => "",
        "Pause" => "",
        "Stop" => "",
        "Add" => "",
        "Refresh" => "",
        "Music" => "",
        "Next" => "",
        "Previous" => "",
        "Settings" => "",
        "Info" => "",
        "Check" => "",
        _ when name.Length == 1 => name,
        _ when name.Length == 4 && int.TryParse(name, System.Globalization.NumberStyles.HexNumber, null, out int code) && code is >= 0xE000 and <= 0xF8FF
            => char.ConvertFromUtf32(code),
        _ => "",
    };

    /// <summary>Fades a refreshed widget in place without moving it: keyed renders feel continuous.</summary>
    internal static void Reveal(UIElement element, bool firstTime)
    {
        if (firstTime)
            Motion.Enter(element, new Vector3(0, -6, 0), 320, fromOpacity: 0f, fromScale: .92f);
    }
}
