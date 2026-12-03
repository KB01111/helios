using System.Text.Json;
using System.Text.Json.Serialization;

namespace Helios.Library;

/// <summary>
/// A string enum converter with camelCase names and no integer values, usable from source-generated contexts
/// (the non-generic JsonStringEnumConverter needs reflection, which Native AOT and trimming do not allow).
/// </summary>
public sealed class CamelCaseEnumConverter<TEnum>() : JsonStringEnumConverter<TEnum>(JsonNamingPolicy.CamelCase, allowIntegerValues: false)
    where TEnum : struct, Enum;

/// <summary>
/// Shareable files (themes, workspace exports): indented and camelCase. Generated at compile time, so serialization
/// works under trimming and Native AOT without reflection.
/// </summary>
[JsonSourceGenerationOptions(
    WriteIndented = true,
    PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase,
    Converters =
    [
        typeof(CamelCaseEnumConverter<HomeLayout>),
        typeof(CamelCaseEnumConverter<TileShape>),
        typeof(CamelCaseEnumConverter<CornerStyle>),
        typeof(CamelCaseEnumConverter<BackdropStyle>),
        typeof(CamelCaseEnumConverter<WorkspaceItemKind>),
        typeof(CamelCaseEnumConverter<GraphicsQuality>),
    ])]
[JsonSerializable(typeof(ConsoleTheme))]
[JsonSerializable(typeof(WorkspaceDocument))]
[JsonSerializable(typeof(Workspace))]
internal sealed partial class SharedFileJson : JsonSerializerContext;

/// <summary>Settings stored in the database: compact and camelCase.</summary>
[JsonSourceGenerationOptions(
    PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase,
    Converters =
    [
        typeof(CamelCaseEnumConverter<AnimationSpeed>),
        typeof(CamelCaseEnumConverter<TransitionStyle>),
        typeof(CamelCaseEnumConverter<FocusStyle>),
        typeof(CamelCaseEnumConverter<FocusZoom>),
        typeof(CamelCaseEnumConverter<TileLabels>),
        typeof(CamelCaseEnumConverter<HomeFocus>),
        typeof(CamelCaseEnumConverter<SwitcherStyle>),
        typeof(CamelCaseEnumConverter<TilingLayout>),
        typeof(CamelCaseEnumConverter<TilingGaps>),
        typeof(CamelCaseEnumConverter<ClockFace>),
        typeof(CamelCaseEnumConverter<MotionCurve>),
        typeof(CamelCaseEnumConverter<BarStyle>),
    ])]
[JsonSerializable(typeof(UiPreferences))]
[JsonSerializable(typeof(DesktopReplacement))]
[JsonSerializable(typeof(HeliosModeSession))]
internal sealed partial class SettingsJson : JsonSerializerContext;
