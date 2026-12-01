using System.Text.Json;

namespace Helios.Plugin.Client;

/// <summary>Typed calls for each protocol method.</summary>
public static class CoreApi
{
    public static Task<HealthResult?> HealthAsync(this CoreSupervisor core, CancellationToken cancellation = default) =>
        core.CallAsync("health", null, CoreJson.Default.HealthResult, cancellation: cancellation);

    public static async Task<IReadOnlyList<PluginInfo>> ListPluginsAsync(this CoreSupervisor core, CancellationToken cancellation = default) =>
        await core.CallAsync("list_plugins", null, CoreJson.Default.PluginInfoArray, cancellation: cancellation).ConfigureAwait(false) ?? [];

    public static async Task<IReadOnlyList<CommandInfo>> ListCommandsAsync(this CoreSupervisor core, CancellationToken cancellation = default) =>
        await core.CallAsync("list_commands", null, CoreJson.Default.CommandInfoArray, cancellation: cancellation).ConfigureAwait(false) ?? [];

    public static async Task<string> InvokeAsync(this CoreSupervisor core, string plugin, string command, string? argsJson = null, CancellationToken cancellation = default)
    {
        using var args = JsonDocument.Parse(argsJson ?? "null");
        var result = await core.CallAsync("invoke", writer =>
        {
            writer.WriteStartObject();
            writer.WriteString("plugin", plugin);
            writer.WriteString("command", command);
            writer.WritePropertyName("args");
            args.RootElement.WriteTo(writer);
            writer.WriteEndObject();
        }, CoreJson.Default.InvokeResult, cancellation: cancellation).ConfigureAwait(false);
        return result?.Message ?? string.Empty;
    }

    /// <summary>The plugin's widget for a surface, or null when it has nothing to show there.</summary>
    public static Task<Widget?> RenderAsync(this CoreSupervisor core, string plugin, string surface, CancellationToken cancellation = default) =>
        core.CallAsync("render", writer =>
        {
            writer.WriteStartObject();
            writer.WriteString("plugin", plugin);
            writer.WriteString("surface", surface);
            writer.WriteEndObject();
        }, CoreJson.Default.Widget, TimeSpan.FromSeconds(1), cancellation);

    public static Task<PluginInfo?> SetPluginEnabledAsync(this CoreSupervisor core, string plugin, bool enabled, IEnumerable<string> granted, CancellationToken cancellation = default) =>
        core.CallAsync("set_plugin_enabled", writer =>
        {
            writer.WriteStartObject();
            writer.WriteString("plugin", plugin);
            writer.WriteBoolean("enabled", enabled);
            writer.WriteStartArray("granted");
            foreach (string capability in granted)
                writer.WriteStringValue(capability);
            writer.WriteEndArray();
            writer.WriteEndObject();
        }, CoreJson.Default.PluginInfo, cancellation: cancellation);

    public static async Task SetPolicyAsync(this CoreSupervisor core, CoreResourceState state, CancellationToken cancellation = default)
    {
        var client = await core.GetClientAsync(cancellation).ConfigureAwait(false);
        await client.CallAsync("set_policy", writer =>
        {
            writer.WriteStartObject();
            writer.WritePropertyName("state");
            JsonSerializer.Serialize(writer, state, CoreJson.Default.CoreResourceState);
            writer.WriteEndObject();
        }, cancellation: cancellation).ConfigureAwait(false);
    }

    public static async Task SubscribeAsync(this CoreSupervisor core, IEnumerable<string> topics, CancellationToken cancellation = default)
    {
        var client = await core.GetClientAsync(cancellation).ConfigureAwait(false);
        await client.CallAsync("subscribe", writer =>
        {
            writer.WriteStartObject();
            writer.WriteStartArray("topics");
            foreach (string topic in topics)
                writer.WriteStringValue(topic);
            writer.WriteEndArray();
            writer.WriteEndObject();
        }, cancellation: cancellation).ConfigureAwait(false);
    }
}
