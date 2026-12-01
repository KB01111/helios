using Microsoft.UI.Xaml;

namespace Helios_Launcher;

/// <summary>
/// Typed lookups into XAML resources. Under Native AOT, casting the result of the <see cref="ResourceDictionary"/>
/// indexer fails with <see cref="InvalidCastException"/> (seen for <c>Style</c> and <c>Storyboard</c>), while
/// <see cref="ResourceDictionary.TryGetValue"/> with <c>as</c> returns the projected object. Every lookup goes through
/// here, and a missing key or a value of another type fails with a message that names both.
/// </summary>
internal static class AppResources
{
    /// <summary>A resource from the application's dictionary.</summary>
    internal static T Get<T>(string key) where T : class => Get<T>(Application.Current.Resources, key);

    /// <summary>A resource from <paramref name="resources"/>, for example a page's own dictionary.</summary>
    internal static T Get<T>(ResourceDictionary resources, string key) where T : class
    {
        if (!resources.TryGetValue(key, out object? value))
            throw new KeyNotFoundException($"Resource '{key}' is missing.");
        return value as T ?? throw new InvalidCastException(
            $"Resource '{key}' is {value?.GetType().FullName ?? "null"}, not {typeof(T).FullName}.");
    }

    /// <summary>A resource from the application's dictionary, or null when it is missing or of another type.</summary>
    internal static T? Find<T>(string key) where T : class =>
        Application.Current.Resources.TryGetValue(key, out object? value) ? value as T : null;
}
