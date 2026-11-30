using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher;

/// <summary>
/// Footer hints for the input device in use. Helios is keyboard and mouse first, so keys are the default; the
/// colored controller glyphs replace them as soon as a controller is used, and switch back on the next key or mouse move.
/// </summary>
internal static class InputHints
{
    internal sealed record Hint(string Label, string[] Keys, string[] Buttons);

    internal static void Render(Panel target, IEnumerable<Hint> hints, bool controller)
    {
        target.Children.Clear();
        foreach (var hint in hints)
        {
            var keys = controller ? hint.Buttons : hint.Keys;
            if (keys.Length != 0)
                target.Children.Add(Build(hint.Label, keys, controller));
        }
    }

    internal static Hint Of(string label, string keys, string buttons) =>
        new(label, Split(keys), Split(buttons));

    private static string[] Split(string value) => value.Split(' ', StringSplitOptions.RemoveEmptyEntries);

    private static StackPanel Build(string label, string[] keys, bool controller)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 7 };
        foreach (string name in keys)
        {
            var color = !controller ? Microsoft.UI.ColorHelper.FromArgb(255, 170, 176, 190) : name switch
            {
                "A" => Microsoft.UI.ColorHelper.FromArgb(255, 108, 196, 74),
                "B" => Microsoft.UI.ColorHelper.FromArgb(255, 232, 82, 82),
                "X" => Microsoft.UI.ColorHelper.FromArgb(255, 76, 146, 235),
                "Y" => Microsoft.UI.ColorHelper.FromArgb(255, 240, 192, 48),
                _ => Microsoft.UI.ColorHelper.FromArgb(255, 150, 156, 170),
            };
            bool face = controller && name.Length == 1;
            panel.Children.Add(new Border
            {
                MinWidth = face ? 24 : 30,
                Height = 24,
                Padding = new Thickness(face ? 0 : 7, 0, face ? 0 : 7, 0),
                // Keys are keycaps (rounded squares); controller buttons are round.
                CornerRadius = new CornerRadius(controller ? 12 : 6),
                BorderThickness = new Thickness(1.5),
                BorderBrush = new SolidColorBrush(color),
                Child = new TextBlock
                {
                    Text = name,
                    FontSize = face ? 12 : 11,
                    FontWeight = Microsoft.UI.Text.FontWeights.Bold,
                    Foreground = new SolidColorBrush(color),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                },
            });
        }
        panel.Children.Add(new TextBlock { Text = label, FontSize = 13, VerticalAlignment = VerticalAlignment.Center });
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetAccessibilityView(panel, Microsoft.UI.Xaml.Automation.Peers.AccessibilityView.Raw);
        return panel;
    }
}
