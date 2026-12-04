using Helios.Library;
using Microsoft.UI.Composition;
using Microsoft.UI.Dispatching;
using Windows.UI.ViewManagement;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Owns the graphics quality level, folds in the Windows accessibility settings, shares composition resources
/// between effects, calms the background on the Work desktop, and suspends every continuous effect while a game or a
/// maximized window has the foreground.
/// </summary>
internal sealed class GraphicsEngine
{
    private readonly UISettings _settings = new();
    private readonly DispatcherQueue _queue;
    private CompositionRadialGradientBrush? _sheen;
    private SurfaceFactory? _surfaces;

    internal GraphicsEngine(DispatcherQueue queue)
    {
        _queue = queue;
        Profile = Build();
        Motion.Enabled = Profile.Motion;
        Motion.DurationScale = Preferences.DurationScale;
        try
        {
            // Both settings can change while Helios runs; the events arrive on a background thread.
            _settings.AnimationsEnabledChanged += (_, _) => _queue.TryEnqueue(Refresh);
            _settings.AdvancedEffectsEnabledChanged += (_, _) => _queue.TryEnqueue(Refresh);
        }
        catch (Exception error) when (error is System.Runtime.InteropServices.COMException or InvalidCastException)
        {
            // Older builds without these events keep the values read at startup.
        }
    }

    internal GraphicsQuality Quality { get; private set; } = GraphicsQuality.Balanced;
    internal GraphicsProfile Profile { get; private set; }
    internal Compositor Compositor => Motion.Compositor;

    /// <summary>Settings > Motion and Graphics choices. They can switch effects off, never on past the quality level.</summary>
    internal UiPreferences Preferences { get; private set; } = UiPreferences.Default;

    /// <summary>Win2D surfaces shared by every effect (focus glow, particles), created on first use.</summary>
    internal SurfaceFactory Surfaces => _surfaces ??= new SurfaceFactory(Compositor, _queue);

    /// <summary>True while a game (or any other app) has the foreground and Helios renders nothing continuous.</summary>
    internal bool Suspended { get; private set; }

    internal event Action? ProfileChanged;
    internal event Action? SuspendedChanged;

    internal void SetQuality(GraphicsQuality quality)
    {
        if (quality == Quality)
            return;
        Quality = quality;
        Refresh();
    }

    internal void SetPreferences(UiPreferences preferences)
    {
        if (preferences == Preferences)
            return;
        Preferences = preferences;
        Motion.DurationScale = preferences.DurationScale;
        Motion.Curve = preferences.Curve;
        ShellTransitions.LayoutMotion = preferences.LayoutMotion;
        ShellTransitions.ParallaxScrolling = preferences.Parallax;
        Refresh();
        ShellTransitions.Refresh();
    }

    /// <summary>True while the Work desktop shows: the calm profile applies and UI transitions stay short.</summary>
    internal bool WorkDesktop { get; private set; }

    internal void SetWorkDesktop(bool workDesktop)
    {
        if (workDesktop == WorkDesktop)
            return;
        WorkDesktop = workDesktop;
        Motion.WorkDesktop = workDesktop;
        Refresh(refreshTransitions: true);
    }

    internal void SetSuspended(bool suspended)
    {
        if (suspended == Suspended)
            return;
        Suspended = suspended;
        SuspendedChanged?.Invoke();
    }

    private void Refresh() => Refresh(refreshTransitions: false);

    private void Refresh(bool refreshTransitions)
    {
        var next = Build();
        if (next == Profile)
        {
            if (refreshTransitions)
                ShellTransitions.Refresh();
            return;
        }
        Profile = next;
        Motion.Enabled = next.Motion;
        ShellTransitions.Refresh();
        ProfileChanged?.Invoke();
    }

    private GraphicsProfile Build()
    {
        bool animations = true, transparency = true;
        try
        {
            animations = _settings.AnimationsEnabled;
            transparency = _settings.AdvancedEffectsEnabled;
        }
        catch (System.Runtime.InteropServices.COMException)
        {
        }
        var profile = GraphicsProfile.For(Quality, animations, transparency).With(Preferences);
        return WorkDesktop ? profile.ForWorkDesktop() : profile;
    }

    /// <summary>The soft specular highlight that follows the mouse across tiles. One brush serves every tile.</summary>
    internal CompositionRadialGradientBrush SheenBrush
    {
        get
        {
            if (_sheen is not null)
                return _sheen;
            var compositor = Compositor;
            _sheen = compositor.CreateRadialGradientBrush();
            _sheen.ColorStops.Add(compositor.CreateColorGradientStop(0, global::Windows.UI.Color.FromArgb(0x46, 255, 255, 255)));
            _sheen.ColorStops.Add(compositor.CreateColorGradientStop(.45f, global::Windows.UI.Color.FromArgb(0x14, 255, 255, 255)));
            _sheen.ColorStops.Add(compositor.CreateColorGradientStop(1, global::Windows.UI.Color.FromArgb(0, 255, 255, 255)));
            return _sheen;
        }
    }
}
