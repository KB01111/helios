using Helios.Plugin.Client;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Helios_Launcher;

/// <summary>Settings → Plugins: Helios Core status, each plugin's state, permissions, resource use and consent.</summary>
public sealed partial class Dashboard
{
    private bool _renderingPlugins;

    private static readonly Dictionary<string, string> CapabilityText = new(StringComparer.Ordinal)
    {
        ["media_read"] = "See what is playing",
        ["media_control"] = "Play, pause and skip media",
        ["filesystem"] = "Read and write your files",
        ["network"] = "Connect to the internet",
        ["clipboard"] = "Read your clipboard history",
        ["notifications"] = "Show notifications",
    };

    private void RenderCoreState()
    {
        if (_core is not { } core)
            return;
        CoreState.Text = core.Status switch
        {
            CoreStatus.Idle => "Helios Core is not running. It starts when a plugin is needed.",
            CoreStatus.Starting => "Starting Helios Core…",
            CoreStatus.Running => _lifecycle.Recovery
                ? "Running in safe mode after an unexpected exit: only plugins that ship with Helios can load."
                : "Helios Core is running.",
            CoreStatus.Restarting => $"Helios Core stopped and will restart when needed. {core.LastError}",
            _ => $"Plugins are unavailable. {core.LastError}",
        };
        RestartCoreButton.Content = core.Status == CoreStatus.Unavailable ? "Try again" : "Restart Helios Core";
    }

    /// <summary>Opening this page is an explicit request, so it may start Helios Core.</summary>
    private async Task RenderPluginsAsync()
    {
        if (_renderingPlugins || _core is not { } core)
            return;
        _renderingPlugins = true;
        try
        {
            RenderCoreState();
            IReadOnlyList<PluginInfo> plugins;
            try
            {
                plugins = await core.ListPluginsAsync();
            }
            catch (Exception error) when (error is CoreException or CoreUnavailableException)
            {
                PluginRows.Children.Clear();
                RenderCoreState();
                return;
            }
            _pluginList = plugins;
            RenderCoreState();
            PluginRows.Children.Clear();
            if (plugins.Count == 0)
                PluginRows.Children.Add(new TextBlock { Text = "No plugins are installed.", Foreground = ThemeBrush("HeliosMuted") });
            foreach (var plugin in plugins)
                PluginRows.Children.Add(PluginRow(plugin));
        }
        finally
        {
            _renderingPlugins = false;
        }
    }

    private FrameworkElement PluginRow(PluginInfo plugin)
    {
        var details = new StackPanel { Spacing = 4 };
        details.Children.Add(new TextBlock
        {
            Text = $"{plugin.Name}  {plugin.Version}",
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });
        if (plugin.Description.Length > 0)
            details.Children.Add(new TextBlock { Text = plugin.Description, TextWrapping = TextWrapping.Wrap, Foreground = ThemeBrush("HeliosMuted") });
        string permissions = plugin.Requested.Count == 0
            ? "Needs no permissions"
            : "Asks to: " + string.Join(", ", plugin.Requested.Select(key => CapabilityText.GetValueOrDefault(key, key)));
        string stats = plugin.Stats is { Calls: > 0 } use
            ? $" · {use.Calls} calls, {use.PeakMemoryBytes / 1024.0 / 1024.0:F1} MB peak, {use.TotalCallMicros / 1000.0 / use.Calls:F1} ms average"
            : string.Empty;
        details.Children.Add(new TextBlock
        {
            Text = $"{StateText(plugin.State)} · {(plugin.Bundled ? "Ships with Helios" : "Installed by you")} · {permissions}{stats}",
            FontSize = 12,
            TextWrapping = TextWrapping.Wrap,
            Foreground = ThemeBrush("HeliosMuted"),
        });
        if (plugin.Error is { Length: > 0 } error)
            details.Children.Add(new TextBlock { Text = error, FontSize = 12, TextWrapping = TextWrapping.Wrap, Foreground = ThemeBrush("HeliosAccentText") });

        bool on = plugin.State is not (PluginState.Disabled or PluginState.Invalid);
        var toggle = new ToggleSwitch { IsOn = on, IsEnabled = plugin.State != PluginState.Invalid, OnContent = "On", OffContent = "Off" };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(toggle, $"{plugin.Name} plugin");
        toggle.Toggled += (_, _) =>
        {
            if (toggle.IsOn == on)
                return;
            if (toggle.IsOn && plugin.Requested.Count > 0)
                AskConsent(plugin, toggle);
            else
                _ = SetPluginEnabledAsync(plugin, toggle.IsOn, toggle.IsOn ? plugin.Requested : []);
        };

        var row = new Grid { ColumnSpacing = 16 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.Children.Add(details);
        Grid.SetColumn(toggle, 1);
        row.Children.Add(toggle);
        return new Border { Child = row, Padding = new Thickness(16, 12, 16, 12), CornerRadius = new CornerRadius(14), Background = ThemeBrush("HeliosChip") };
    }

    private static string StateText(PluginState state) => state switch
    {
        PluginState.Ready => "Ready",
        PluginState.Running => "Running",
        PluginState.Suspended => "Paused while a game runs",
        PluginState.Disabled => "Off",
        PluginState.NeedsConsent => "Waiting for permission",
        PluginState.Faulted => "Turned off after repeated failures",
        _ => "Cannot run",
    };

    /// <summary>The permission prompt. Nothing is granted until the user chooses Allow.</summary>
    private void AskConsent(PluginInfo plugin, ToggleSwitch toggle)
    {
        string asks = string.Join("\n", plugin.Requested.Select(key => "• " + CapabilityText.GetValueOrDefault(key, key)));
        OpenPowerMenu(fromClose: false);
        ShowPowerCard($"Allow {plugin.Name}?", $"{plugin.Name} asks to:\n{asks}\n\nYou can turn it off again here at any time.",
        (PowerChoice[])[
            new("", "Allow", () =>
            {
                ClosePowerMenu();
                _ = SetPluginEnabledAsync(plugin, true, plugin.Requested);
            }, Accent: true),
            new("", "Don't allow", () =>
            {
                ClosePowerMenu(playSound: true);
                toggle.IsOn = false;
            }, Cue: MenuCue.Back),
        ]);
    }

    private async Task SetPluginEnabledAsync(PluginInfo plugin, bool enabled, IReadOnlyList<string> granted)
    {
        if (_core is not { } core)
            return;
        try
        {
            await core.SetPluginEnabledAsync(plugin.Id, enabled, granted);
            Status.Text = enabled ? $"{plugin.Name} is on." : $"{plugin.Name} is off.";
        }
        catch (Exception error) when (error is CoreException or CoreUnavailableException)
        {
            Status.Text = $"Could not change {plugin.Name}. {error.Message}";
        }
        _pluginCommands = [];
        await RenderPluginsAsync();
        await RefreshPluginWidgetsAsync();
    }

    private async void RefreshPluginsClicked(object sender, RoutedEventArgs args) => await RenderPluginsAsync();

    private async void RestartCoreClicked(object sender, RoutedEventArgs args) => await RestartCoreAsync();

    private async Task RestartCoreAsync()
    {
        if (_core is { } old)
        {
            await old.DisposeAsync();
        }
        _core = CreateCore(_lifecycle.Recovery);
        _pluginCommands = [];
        Replace(PluginBar, []);
        Status.Text = "Restarting Helios Core…";
        await RenderPluginsAsync();
        Status.Text = _core.Status == CoreStatus.Running ? "Helios Core restarted." : $"Helios Core did not start. {_core.LastError}";
        await RefreshPluginWidgetsAsync();
    }
}
