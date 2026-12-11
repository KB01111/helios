using System.Numerics;
using System.Runtime.InteropServices.WindowsRuntime;
using Helios.Library;
using Helios_Launcher.Windows;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using WinColor = Windows.UI.Color;

namespace Helios_Launcher.Graphics;

/// <summary>
/// The app switcher's compact radial wheel. Every icon's position, scale and opacity — together with the Blue Space
/// translucent glass disc, specular rim hairline, orbital track, 12-o'clock focus detent arc and radial halo — is
/// driven on the WinUI 3 GPU compositor from one shared property set. Rapid Alt+Tab bursts retarget a velocity-
/// preserving spring with zero UI-thread frame ticks and zero per-step brush allocations.
/// </summary>
internal sealed class AppRing : ISwitcherView
{
    private const float Radians = MathF.PI / 180f;
    private const float DetentRimArc = .105f;   // ~38° luminous rim detent crowning 12 o'clock.
    private const float DetentTrackArc = .17f;  // ~61° accent cradle along the orbital track behind 12 o'clock.
    private const float HaloRestOpacity = .62f;   // Accent halo behind the focused icon at rest; pulses up on each step.
    private const float DetentRestOpacity = .82f; // 12-o'clock detent at rest; flashes to 1 on each step.
    private const double MaxEntranceStaggerMs = 36;
    private const double StepPulseMs = 160;
    private const double CommitMs = 125;
    private const double CancelMs = 112;

    private static readonly Thickness RestBorder = new(1);
    private static readonly Thickness SelectedBehindHoverBorder = new(1.25);
    private static readonly Thickness FocusedBorder = new(2);

    private readonly GraphicsEngine _graphics;
    private readonly FrameworkElement _decorHost;
    private readonly Canvas _icons;
    private readonly CompositionPropertySet _ring;
    private readonly ContainerVisual _decor;
    private readonly ContainerVisual _wheelDecor;

    // Blue Space radial glass plate + directional ambient shadow + 1px specular rim hairline + hub well hairline.
    private readonly LayerVisual _plateLayer;
    private readonly DropShadow _plateShadow;
    private readonly ShapeVisual _plateVisual;
    private readonly CompositionEllipseGeometry _plateFillGeometry;
    private readonly CompositionColorGradientStop _plateStopTop;
    private readonly CompositionColorGradientStop _plateStopMid;
    private readonly CompositionColorGradientStop _plateStopEdge;
    private readonly CompositionEllipseGeometry _plateRimGeometry;
    private readonly CompositionColorGradientStop _rimStopTop;
    private readonly CompositionColorGradientStop _rimStopMid;
    private readonly CompositionColorGradientStop _rimStopEdge;
    private readonly CompositionColorBrush _hubRingBrush;
    private readonly CompositionEllipseGeometry _hubRingGeometry;

    // Precision orbital track + 12-o'clock focus detent arc (both on track and outer glass rim).
    private readonly ShapeVisual _trackVisual;
    private readonly CompositionEllipseGeometry _track;
    private readonly CompositionColorBrush _trackBrush;
    private readonly CompositionEllipseGeometry _detentTrack;
    private readonly CompositionColorBrush _detentTrackBrush;
    private readonly ShapeVisual _detentVisual;
    private readonly CompositionEllipseGeometry _detentRim;
    private readonly CompositionColorBrush _detentRimBrush;

    // Soft radial accent halo behind the 12-o'clock focus slot.
    private readonly SpriteVisual _halo;
    private readonly CompositionColorGradientStop _haloInner;
    private readonly CompositionColorGradientStop _haloMid;
    private readonly CompositionColorGradientStop _haloOuter;

    // Cached XAML brushes (zero allocations in UpdateChips hot path).
    private readonly SolidColorBrush _chipBgRest;
    private readonly SolidColorBrush _chipBgFocused;
    private readonly SolidColorBrush _chipBorderRest;
    private readonly SolidColorBrush _chipBorderHover;
    private readonly SolidColorBrush _chipBorderAccent;
    private readonly SolidColorBrush _fallbackForeground;

    private readonly List<Item> _items = [];
    private Vector2 _center;
    private RingMetrics _metrics;
    private float _plateRadius;
    private float _angle;
    private int _selected;
    private int _hovered = -1;

    private sealed class Item(FrameworkElement element, CompositionPropertySet properties, Border chip)
    {
        internal FrameworkElement Element { get; } = element;
        internal CompositionPropertySet Properties { get; } = properties;
        internal Border Chip { get; } = chip;

        /// <summary>Where the icon sits on the ring (degrees), or is heading after a reflow.</summary>
        internal float Theta { get; set; }
    }

    internal AppRing(GraphicsEngine graphics, FrameworkElement decorHost, Canvas icons)
    {
        _graphics = graphics;
        _decorHost = decorHost;
        _icons = icons;
        var compositor = graphics.Compositor;

        _ring = compositor.CreatePropertySet();
        _ring.InsertScalar("Angle", 0);
        _ring.InsertScalar("Radius", 112);
        _ring.InsertScalar("Open", 0);
        _ring.InsertScalar("Fade", 0);

        _decor = compositor.CreateContainerVisual();
        _wheelDecor = compositor.CreateContainerVisual();
        _decor.Children.InsertAtTop(_wheelDecor);

        // Scale and fade the entire wheel plate, track, detent and halo in lockstep with the ring's Open & Fade.
        var wheelScale = compositor.CreateExpressionAnimation("Vector3(ring.Open, ring.Open, 1)");
        wheelScale.SetReferenceParameter("ring", _ring);
        _wheelDecor.StartAnimation("Scale", wheelScale);

        var wheelOpacity = compositor.CreateExpressionAnimation("Clamp(ring.Fade, 0, 1)");
        wheelOpacity.SetReferenceParameter("ring", _ring);
        _wheelDecor.StartAnimation("Opacity", wheelOpacity);

        // Layer 0: a translucent dark-glass radial disc in the desktop palette + directional ambient shadow + 1px specular rim.
        _plateShadow = compositor.CreateDropShadow();
        _plateShadow.Color = TokenColor(DesktopPalette.Current.Shadow, 0xC4);
        _plateShadow.BlurRadius = 22f;
        _plateShadow.Offset = new Vector3(0, 8, 0);

        _plateFillGeometry = compositor.CreateEllipseGeometry();
        var plateFillBrush = compositor.CreateRadialGradientBrush();
        plateFillBrush.MappingMode = CompositionMappingMode.Relative;
        plateFillBrush.EllipseCenter = new Vector2(.5f, .36f);
        plateFillBrush.EllipseRadius = new Vector2(.68f, .68f);
        _plateStopTop = compositor.CreateColorGradientStop(0f, TokenColor(DesktopPalette.Current.GlassElevated, 0xEA));
        _plateStopMid = compositor.CreateColorGradientStop(.68f, TokenColor(DesktopPalette.Current.GlassBase, 0xE2));
        _plateStopEdge = compositor.CreateColorGradientStop(1f, TokenColor(DesktopPalette.Current.WallpaperTop, 0xDC));
        plateFillBrush.ColorStops.Add(_plateStopTop);
        plateFillBrush.ColorStops.Add(_plateStopMid);
        plateFillBrush.ColorStops.Add(_plateStopEdge);
        var plateFillShape = compositor.CreateSpriteShape(_plateFillGeometry);
        plateFillShape.FillBrush = plateFillBrush;

        _plateRimGeometry = compositor.CreateEllipseGeometry();
        var rimBrush = compositor.CreateLinearGradientBrush();
        rimBrush.MappingMode = CompositionMappingMode.Relative;
        rimBrush.StartPoint = new Vector2(.5f, 0f);
        rimBrush.EndPoint = new Vector2(.5f, 1f);
        _rimStopTop = compositor.CreateColorGradientStop(0f, TokenColor(DesktopPalette.Current.Catchlight, 0x38));
        _rimStopMid = compositor.CreateColorGradientStop(.45f, TokenColor(DesktopPalette.Current.Hairline, 0x1E));
        _rimStopEdge = compositor.CreateColorGradientStop(1f, TokenColor(DesktopPalette.Current.Hairline, 0x0C));
        rimBrush.ColorStops.Add(_rimStopTop);
        rimBrush.ColorStops.Add(_rimStopMid);
        rimBrush.ColorStops.Add(_rimStopEdge);
        var plateRimShape = compositor.CreateSpriteShape(_plateRimGeometry);
        plateRimShape.StrokeBrush = rimBrush;
        plateRimShape.StrokeThickness = 1f;

        _hubRingGeometry = compositor.CreateEllipseGeometry();
        var hubRingShape = compositor.CreateSpriteShape(_hubRingGeometry);
        _hubRingBrush = compositor.CreateColorBrush(TokenColor(DesktopPalette.Current.Divider, 0x1E));
        hubRingShape.StrokeBrush = _hubRingBrush;
        hubRingShape.StrokeThickness = 1f;

        _plateVisual = compositor.CreateShapeVisual();
        _plateVisual.RelativeSizeAdjustment = Vector2.One;
        _plateVisual.Shapes.Add(plateFillShape);
        _plateVisual.Shapes.Add(hubRingShape);
        _plateVisual.Shapes.Add(plateRimShape);

        _plateLayer = compositor.CreateLayerVisual();
        _plateLayer.Shadow = _plateShadow;
        _plateLayer.Children.InsertAtTop(_plateVisual);
        _wheelDecor.Children.InsertAtBottom(_plateLayer);

        // Layer 1: Precision orbital rail + subtle 12-o'clock accent cradle on the track.
        var defaultAccent = TokenColor(BlueSpaceTokens.Accent, 0xFF);
        _track = compositor.CreateEllipseGeometry();
        _track.TrimOffset = .75f;
        _trackBrush = compositor.CreateColorBrush(BlendHairlineWithAccent(defaultAccent));
        var trackShape = compositor.CreateSpriteShape(_track);
        trackShape.StrokeThickness = 1.5f;
        trackShape.StrokeBrush = _trackBrush;

        _detentTrack = compositor.CreateEllipseGeometry();
        _detentTrack.TrimOffset = .75f - DetentTrackArc / 2f;
        _detentTrack.TrimStart = 0f;
        _detentTrack.TrimEnd = DetentTrackArc;
        _detentTrackBrush = compositor.CreateColorBrush(WinColor.FromArgb(0x88, defaultAccent.R, defaultAccent.G, defaultAccent.B));
        var detentTrackShape = compositor.CreateSpriteShape(_detentTrack);
        detentTrackShape.StrokeThickness = 2f;
        detentTrackShape.StrokeBrush = _detentTrackBrush;
        detentTrackShape.StrokeStartCap = CompositionStrokeCap.Round;
        detentTrackShape.StrokeEndCap = CompositionStrokeCap.Round;

        _trackVisual = compositor.CreateShapeVisual();
        _trackVisual.Shapes.Add(trackShape);
        _trackVisual.Shapes.Add(detentTrackShape);
        _wheelDecor.Children.InsertAtTop(_trackVisual);

        // Layer 2: Authored 12-o'clock focus detent arc crowning the outer glass rim.
        _detentRim = compositor.CreateEllipseGeometry();
        _detentRim.TrimOffset = .75f - DetentRimArc / 2f;
        _detentRim.TrimStart = 0f;
        _detentRim.TrimEnd = DetentRimArc;
        _detentRimBrush = compositor.CreateColorBrush(WinColor.FromArgb(0xEC, defaultAccent.R, defaultAccent.G, defaultAccent.B));
        var detentRimShape = compositor.CreateSpriteShape(_detentRim);
        detentRimShape.StrokeThickness = 2.25f;
        detentRimShape.StrokeBrush = _detentRimBrush;
        detentRimShape.StrokeStartCap = CompositionStrokeCap.Round;
        detentRimShape.StrokeEndCap = CompositionStrokeCap.Round;

        _detentVisual = compositor.CreateShapeVisual();
        _detentVisual.Opacity = DetentRestOpacity;
        _detentVisual.Shapes.Add(detentRimShape);
        _wheelDecor.Children.InsertAtTop(_detentVisual);

        // Layer 3: Soft radial accent halo behind the 12-o'clock focus slot.
        var glow = compositor.CreateRadialGradientBrush();
        _haloInner = compositor.CreateColorGradientStop(0f, WinColor.FromArgb(0x78, defaultAccent.R, defaultAccent.G, defaultAccent.B));
        _haloMid = compositor.CreateColorGradientStop(.5f, WinColor.FromArgb(0x24, defaultAccent.R, defaultAccent.G, defaultAccent.B));
        _haloOuter = compositor.CreateColorGradientStop(1f, WinColor.FromArgb(0, defaultAccent.R, defaultAccent.G, defaultAccent.B));
        glow.ColorStops.Add(_haloInner);
        glow.ColorStops.Add(_haloMid);
        glow.ColorStops.Add(_haloOuter);
        _halo = compositor.CreateSpriteVisual();
        _halo.Brush = glow;
        _halo.Opacity = HaloRestOpacity;
        _wheelDecor.Children.InsertAtTop(_halo);

        // Cached Blue Space chip brushes (eliminates per-step brush allocations in UpdateChips).
        _chipBgRest = new SolidColorBrush(TokenColor(DesktopPalette.Current.GlassBase, 0xCC));
        _chipBgFocused = new SolidColorBrush(TokenColor(DesktopPalette.Current.GlassElevated, 0xF0));
        _chipBorderRest = new SolidColorBrush(TokenColor(DesktopPalette.Current.Hairline, 0x26));
        _chipBorderHover = new SolidColorBrush(TokenColor(DesktopPalette.Current.HairlineHover, 0x60));
        _chipBorderAccent = new SolidColorBrush(TokenColor(BlueSpaceTokens.AccentBright, 0xFF));
        _fallbackForeground = new SolidColorBrush(TokenColor(DesktopPalette.Current.TextPrimary, 0xEC));

        ElementCompositionPreview.SetElementChildVisual(decorHost, _decor);
    }

    /// <summary>Puts the ring's glass disc, track, detent and halo under the icons (the frames view shares the host).</summary>
    public void Attach() => ElementCompositionPreview.SetElementChildVisual(_decorHost, _decor);

    public int Count => _items.Count;
    public int Selected => _selected;

    /// <summary>The icon under the pointer, or -1. The pointer highlights in place; only keys, buttons and the wheel turn the ring.</summary>
    public int Hovered => _hovered;

    /// <summary>What the caption, preview and a commit refer to: the hovered icon, else the one at the top.</summary>
    public int Focused => _hovered >= 0 && _hovered < _items.Count ? _hovered : _selected;

    /// <summary>The outer radius (in DIPs) of the translucent dark-glass wheel plate.</summary>
    internal float PlateRadius => _plateRadius;

    /// <summary>True when <paramref name="point"/> (in stage coordinates) falls inside the circular glass wheel plate.</summary>
    internal bool IsInsidePlate(Vector2 point) => Vector2.DistanceSquared(point, _center) <= _plateRadius * _plateRadius;

    /// <summary>Lays the wheel out for a host center, ring metrics, and optional explicit glass plate radius.</summary>
    internal void Measure(Vector2 center, RingMetrics metrics, float plateRadius = 0)
    {
        _center = center;
        _metrics = metrics;
        _plateRadius = plateRadius > 0
            ? plateRadius
            : MathF.Ceiling(metrics.Radius + metrics.IconSize * RingLayout.MaxScale * .5f + 14f);

        _ring.InsertScalar("Radius", metrics.Radius);
        _wheelDecor.CenterPoint = new Vector3(center.X, center.Y, 0);

        // Glass plate + rim hairline + inner hub well hairline.
        float plateHalf = _plateRadius + 2f;
        var plateCenter = new Vector2(plateHalf, plateHalf);
        _plateLayer.Size = new Vector2(plateHalf * 2f);
        _plateLayer.Offset = new Vector3(center.X - plateHalf, center.Y - plateHalf, 0);
        _plateFillGeometry.Center = plateCenter;
        _plateFillGeometry.Radius = new Vector2(_plateRadius);
        _plateRimGeometry.Center = plateCenter;
        _plateRimGeometry.Radius = new Vector2(MathF.Max(1f, _plateRadius - .5f));
        float hubRadius = MathF.Max(16f, metrics.Radius - metrics.IconSize * RingLayout.MaxScale * .56f);
        _hubRingGeometry.Center = plateCenter;
        _hubRingGeometry.Radius = new Vector2(hubRadius);

        // Orbital rail + 12-o'clock track detent cradle.
        float trackHalf = metrics.Radius + 16f;
        var trackCenter = new Vector2(trackHalf, trackHalf);
        _trackVisual.Size = new Vector2(trackHalf * 2f);
        _trackVisual.Offset = new Vector3(center.X - trackHalf, center.Y - trackHalf, 0);
        _track.Center = trackCenter;
        _track.Radius = new Vector2(metrics.Radius);
        _detentTrack.Center = trackCenter;
        _detentTrack.Radius = new Vector2(metrics.Radius);

        // 12-o'clock rim detent arc.
        _detentVisual.Size = new Vector2(plateHalf * 2f);
        _detentVisual.Offset = new Vector3(center.X - plateHalf, center.Y - plateHalf, 0);
        _detentRim.Center = plateCenter;
        _detentRim.Radius = new Vector2(MathF.Max(1f, _plateRadius - 1.5f));

        // Soft 12-o'clock radial accent halo.
        float halo = metrics.IconSize * 2.35f;
        _halo.Size = new Vector2(halo);
        _halo.CenterPoint = new Vector3(halo / 2f, halo / 2f, 0);
        _halo.Offset = new Vector3(center.X - halo / 2f, center.Y - metrics.Radius - halo / 2f, 0);

        foreach (var item in _items)
            Place(item);
    }

    public void SetAccent(WinColor accent)
    {
        _chipBorderAccent.Color = accent;
        _haloInner.Color = WinColor.FromArgb(0x78, accent.R, accent.G, accent.B);
        _haloMid.Color = WinColor.FromArgb(0x24, accent.R, accent.G, accent.B);
        _haloOuter.Color = WinColor.FromArgb(0, accent.R, accent.G, accent.B);
        _detentRimBrush.Color = WinColor.FromArgb(0xEC, accent.R, accent.G, accent.B);
        _detentTrackBrush.Color = WinColor.FromArgb(0x88, accent.R, accent.G, accent.B);
        _trackBrush.Color = BlendHairlineWithAccent(accent);
    }

    /// <summary>Builds the icons for a new set of windows. Icons arrive asynchronously and fade in as they decode.</summary>
    public void Populate(IReadOnlyList<TaskWindow> windows, int selected, double rasterScale)
    {
        Clear();
        float step = RingLayout.Step(windows.Count);
        for (int index = 0; index < windows.Count; index++)
        {
            var item = CreateItem(windows[index], rasterScale);
            item.Theta = index * step;
            item.Properties.InsertScalar("Theta", item.Theta);
            _items.Add(item);
            _icons.Children.Add(item.Element);
            Place(item);
            Bind(item);
        }
        _selected = RingLayout.Wrap(selected, windows.Count);
        _hovered = -1;
        _angle = _selected * step;
        _ring.InsertScalar("Angle", _angle);
        _ring.InsertScalar("Open", 0);
        _ring.InsertScalar("Fade", 0);
        UpdateChips();
    }

    /// <summary>Removes every icon and releases its composition property set.</summary>
    public void Clear()
    {
        _ring.StopAnimation("Angle");
        _ring.StopAnimation("Open");
        _ring.StopAnimation("Fade");
        // Leaving the tree ends each icon's expressions; the property sets are released with them.
        foreach (var item in _items)
            item.Properties.Dispose();
        _items.Clear();
        _icons.Children.Clear();
    }

    // ---- Motion ----

    /// <summary>
    /// Compact operate-mode entrance bloom (~165–185 ms perceived): glass disc & orbital ring bloom smoothly from
    /// center with a crisp opacity ramp, orbital track sweep, symmetric 12-o'clock detent reveal, subtle angle settle,
    /// and tightly capped outward icon stagger (&lt;= 36 ms total).
    /// </summary>
    public void AnimateOpen()
    {
        var profile = _graphics.Profile;
        ApplySurfaceProfile(profile);
        _halo.IsVisible = profile.RingGlow;

        StopDecorAnimations();
        foreach (var item in _items)
        {
            item.Properties.StopAnimation("Pop");
            item.Properties.StopAnimation("Alpha");
            item.Properties.StopAnimation("Hover");
            item.Properties.InsertScalar("Hover", 0f);
        }

        if (!Motion.Enabled)
        {
            _ring.InsertScalar("Angle", _angle);
            _ring.InsertScalar("Open", 1f);
            _ring.InsertScalar("Fade", 1f);
            _track.TrimOffset = .75f;
            _track.TrimEnd = 1f;
            _detentTrack.TrimStart = 0f;
            _detentTrack.TrimEnd = DetentTrackArc;
            _detentRim.TrimStart = 0f;
            _detentRim.TrimEnd = DetentRimArc;
            _detentVisual.Opacity = DetentRestOpacity;
            _halo.Opacity = HaloRestOpacity;
            _halo.Scale = Vector3.One;
            foreach (var item in _items)
            {
                item.Properties.InsertScalar("Pop", 1f);
                item.Properties.InsertScalar("Alpha", 1f);
            }
            return;
        }

        // Bloom outward from 0.60 -> 1.0 with a crisp critically-near-damped spring (no mushy cartoon bounce).
        _ring.InsertScalar("Open", .60f);
        Motion.SpringScalar(_ring, "Open", 1f, damping: .72f, periodMs: 40);

        // Crisp Decelerate opacity ramp (~105 ms) so glass disc, rim, track and detent appear cleanly with zero jump.
        _ring.InsertScalar("Fade", 0f);
        Motion.ScalarFrom(_ring, "Fade", 0f, 1f, 105, Motion.Decelerate, useWorkDesktopClamp: false);

        // Subtle initial angle sweep into the 12-o'clock detent.
        float step = RingLayout.Step(_items.Count);
        _ring.InsertScalar("Angle", _angle - step * .18f);
        Motion.SpringScalar(_ring, "Angle", _angle, damping: .78f, periodMs: 38);

        // Orbital track sweeps around from 12 o'clock (~175 ms).
        _track.TrimOffset = .75f;
        _track.TrimEnd = .15f;
        Motion.ScalarFrom(_track, "TrimEnd", .15f, 1f, 175, Motion.Decelerate, useWorkDesktopClamp: false);

        // 12-o'clock detent arcs blossom symmetrically outward from dead-center top.
        float halfRim = DetentRimArc / 2f;
        _detentRim.TrimStart = halfRim;
        _detentRim.TrimEnd = halfRim;
        Motion.ScalarFrom(_detentRim, "TrimStart", halfRim, 0f, 175, Motion.Decelerate, useWorkDesktopClamp: false);
        Motion.ScalarFrom(_detentRim, "TrimEnd", halfRim, DetentRimArc, 175, Motion.Decelerate, useWorkDesktopClamp: false);

        float halfTrack = DetentTrackArc / 2f;
        _detentTrack.TrimStart = halfTrack;
        _detentTrack.TrimEnd = halfTrack;
        Motion.ScalarFrom(_detentTrack, "TrimStart", halfTrack, 0f, 175, Motion.Decelerate, useWorkDesktopClamp: false);
        Motion.ScalarFrom(_detentTrack, "TrimEnd", halfTrack, DetentTrackArc, 175, Motion.Decelerate, useWorkDesktopClamp: false);

        _detentVisual.Opacity = 0f;
        Motion.ScalarFrom(_detentVisual, "Opacity", 0f, DetentRestOpacity, 140, Motion.Decelerate, useWorkDesktopClamp: false);

        // Tightly capped outward icon stagger (<= 36 ms total) so icons arrive as one cohesive bloom.
        int maxDist = _items.Count / 2;
        double staggerStep = maxDist > 0 ? Math.Min(9.0, MaxEntranceStaggerMs / maxDist) : 0;
        for (int index = 0; index < _items.Count; index++)
        {
            var item = _items[index];
            int distance = Math.Min(RingLayout.Wrap(index - _selected, _items.Count), RingLayout.Wrap(_selected - index, _items.Count));
            double delay = distance * staggerStep;
            item.Properties.InsertScalar("Pop", .78f);
            item.Properties.InsertScalar("Alpha", 0f);
            Motion.ScalarFrom(item.Properties, "Pop", .78f, 1f, 155, Motion.Decelerate, delayMs: delay, useWorkDesktopClamp: false);
            Motion.ScalarFrom(item.Properties, "Alpha", 0f, 1f, 105, Motion.Decelerate, delayMs: delay, useWorkDesktopClamp: false);
        }

        // Gentle radial halo bloom from 0 opacity (zero start-jump).
        if (profile.RingGlow)
        {
            var compositor = _graphics.Compositor;
            var scale = compositor.CreateVector3KeyFrameAnimation();
            scale.InsertKeyFrame(0f, new Vector3(.80f, .80f, 1f));
            scale.InsertKeyFrame(1f, Vector3.One, Motion.Decelerate);
            scale.Duration = Motion.Ms(180);
            _halo.StartAnimation("Scale", scale);
            _halo.Opacity = 0f;
            Motion.ScalarFrom(_halo, "Opacity", 0f, HaloRestOpacity, 140, Motion.Decelerate, useWorkDesktopClamp: false);
        }
    }

    /// <summary>
    /// Moves the selection one step; the ring springs crisply to bring it to 12 o'clock. A pointer highlight hands
    /// over: the step starts from the icon the pointer was on.
    /// </summary>
    public void Move(int direction)
    {
        if (_items.Count < 2)
            return;
        int from = Focused;
        SetHover(-1);
        _selected = RingLayout.Wrap(from + direction, _items.Count);
        _angle = RingLayout.Target(_angle, _selected, _items.Count, direction);
        Turn();
        UpdateChips();
        PulseStep();
    }

    /// <summary>
    /// Highlights the icon under the pointer with a spring-driven visual lift without turning the ring or altering
    /// hit-test geometry, so hovering never shifts an icon's hit box under the cursor.
    /// </summary>
    public void SetHover(int index)
    {
        if (index >= _items.Count)
            index = -1;
        if (index == _hovered)
            return;
        _hovered = index;
        for (int position = 0; position < _items.Count; position++)
        {
            float target = position == index ? 1f : 0f;
            Motion.SpringScalar(_items[position].Properties, "Hover", target,
                damping: target > 0 ? .68f : .78f, periodMs: 34);
        }
        UpdateChips();
    }

    /// <summary>Turns the ring the short way to bring an icon to 12 o'clock, with the crisp detent micro-pulse.</summary>
    /// <returns>True when the ring turned; false when the icon was already at the top.</returns>
    public bool TurnTo(int index)
    {
        if (index < 0 || index >= _items.Count)
            return false;
        SetHover(-1);
        if (index == _selected)
        {
            UpdateChips();
            return false;
        }
        int forward = RingLayout.Wrap(index - _selected, _items.Count);
        int direction = forward <= _items.Count / 2 ? 1 : -1;
        _selected = index;
        _angle = RingLayout.Target(_angle, _selected, _items.Count, direction);
        Turn();
        UpdateChips();
        PulseStep();
        return true;
    }

    /// <summary>
    /// Fast commit exit (~125 ms, faster than entrance): chosen icon swells cleanly (1.0 -> 1.30), accent halo and
    /// detent give a brief confirm flash and vanish, non-chosen icons fold inward (Pop -> 0.58), and the glass disc
    /// &amp; track fade smoothly with zero orphan linger.
    /// </summary>
    public void AnimateCommit(int chosen)
    {
        if (!Motion.Enabled || _items.Count == 0)
            return;

        Motion.ScalarFast(_ring, "Open", 1.03f, CommitMs, Motion.Decelerate);
        Motion.ScalarFast(_ring, "Fade", 0f, 115, Motion.EaseIn);

        for (int index = 0; index < _items.Count; index++)
        {
            var props = _items[index].Properties;
            if (index == chosen)
            {
                Motion.ScalarFast(props, "Pop", 1.30f, CommitMs, Motion.Decelerate);
                Motion.ScalarFast(props, "Alpha", 0f, 110, Motion.EaseIn, delayMs: 15);
            }
            else
            {
                Motion.ScalarFast(props, "Pop", .58f, 115, Motion.EaseIn);
                Motion.ScalarFast(props, "Alpha", 0f, 95, Motion.EaseIn);
            }
        }

        // Brief confirm flash on the 12-o'clock detent & radial halo before fading completely.
        var compositor = _graphics.Compositor;
        var flashDuration = Motion.Ms(115);

        var detentFlash = compositor.CreateScalarKeyFrameAnimation();
        detentFlash.InsertKeyFrame(.25f, 1f, Motion.Decelerate);
        detentFlash.InsertKeyFrame(1f, 0f, Motion.EaseIn);
        detentFlash.Duration = flashDuration;
        _detentVisual.StartAnimation("Opacity", detentFlash);

        if (_graphics.Profile.RingGlow)
        {
            var haloScale = compositor.CreateVector3KeyFrameAnimation();
            haloScale.InsertKeyFrame(1f, new Vector3(1.24f, 1.24f, 1f), Motion.Decelerate);
            haloScale.Duration = flashDuration;
            _halo.StartAnimation("Scale", haloScale);

            var haloFlash = compositor.CreateScalarKeyFrameAnimation();
            haloFlash.InsertKeyFrame(.25f, 1f, Motion.Decelerate);
            haloFlash.InsertKeyFrame(1f, 0f, Motion.EaseIn);
            haloFlash.Duration = flashDuration;
            _halo.StartAnimation("Opacity", haloFlash);
        }
    }

    /// <summary>Fast cancel exit (~110–115 ms, faster than entrance): clean inward fold and crisp opacity fade.</summary>
    public void AnimateCancel()
    {
        if (!Motion.Enabled)
            return;

        Motion.ScalarFast(_ring, "Open", .80f, CancelMs, Motion.EaseIn);
        Motion.ScalarFast(_ring, "Fade", 0f, 108, Motion.EaseIn);
        foreach (var item in _items)
        {
            Motion.ScalarFast(item.Properties, "Pop", .82f, CancelMs, Motion.EaseIn);
            Motion.ScalarFast(item.Properties, "Alpha", 0f, 108, Motion.EaseIn);
        }
        Motion.ScalarFast(_halo, "Opacity", 0f, 100, Motion.EaseIn);
        Motion.ScalarFast(_detentVisual, "Opacity", 0f, 100, Motion.EaseIn);
    }

    /// <summary>Shrinks an icon away and springs the remaining icons round to close the gap.</summary>
    public void RemoveAt(int target, Action removed)
    {
        if (target < 0 || target >= _items.Count)
            return;
        var item = _items[target];
        SetHover(-1);
        void Finish()
        {
            int index = _items.IndexOf(item);
            if (index < 0)
                return;
            _items.RemoveAt(index);
            _icons.Children.Remove(item.Element);
            item.Properties.Dispose();
            if (_items.Count == 0)
            {
                removed();
                return;
            }
            float step = RingLayout.Step(_items.Count);
            for (int position = 0; position < _items.Count; position++)
            {
                var remaining = _items[position];
                remaining.Theta = position * step;
                Motion.SpringScalar(remaining.Properties, "Theta", remaining.Theta, damping: .78f, periodMs: 42);
            }
            _selected = RingLayout.Wrap(Math.Min(index, _items.Count - 1), _items.Count);
            // Stay on the current turn of the unwrapped angle, or the ring would whirl back to zero.
            _angle = RingLayout.Target(_angle, _selected, _items.Count, 1);
            Turn();
            UpdateChips();
            removed();
        }
        if (!Motion.Enabled)
        {
            Finish();
            return;
        }
        Motion.ScalarFast(item.Properties, "Pop", 0f, 170, Motion.EaseIn);
        Motion.ScalarFast(item.Properties, "Alpha", 0f, 160, Motion.EaseIn);
        Motion.After(180, Finish);
    }

    private void Turn() => Motion.SpringScalar(_ring, "Angle", _angle, damping: .78f, periodMs: 37);

    /// <summary>Crisp 12-o'clock micro-pulse (~1.12 -> 1.0, ~160 ms) acknowledging each step.</summary>
    private void PulseStep()
    {
        if (!Motion.Enabled)
            return;
        Motion.ScalarFrom(_detentVisual, "Opacity", 1f, DetentRestOpacity, StepPulseMs, Motion.Decelerate, useWorkDesktopClamp: false);
        if (!_graphics.Profile.RingGlow)
            return;
        var compositor = _graphics.Compositor;
        var scale = compositor.CreateVector3KeyFrameAnimation();
        scale.InsertKeyFrame(0f, new Vector3(1.12f, 1.12f, 1f));
        scale.InsertKeyFrame(1f, Vector3.One, Motion.Decelerate);
        scale.Duration = Motion.Ms(StepPulseMs);
        _halo.StartAnimation("Scale", scale);
        Motion.ScalarFrom(_halo, "Opacity", .96f, HaloRestOpacity, StepPulseMs, Motion.Decelerate, useWorkDesktopClamp: false);
    }

    private void StopDecorAnimations()
    {
        _ring.StopAnimation("Angle");
        _ring.StopAnimation("Open");
        _ring.StopAnimation("Fade");
        _track.StopAnimation("TrimEnd");
        _detentTrack.StopAnimation("TrimStart");
        _detentTrack.StopAnimation("TrimEnd");
        _detentRim.StopAnimation("TrimStart");
        _detentRim.StopAnimation("TrimEnd");
        _detentVisual.StopAnimation("Opacity");
        _halo.StopAnimation("Opacity");
        _halo.StopAnimation("Scale");
    }

    /// <summary>
    /// Applies the graphics profile and the current desktop palette. Runs at every open: the ring is built once and
    /// reused, and the palette can change live (Ink and Blue Space), so its surface colors are read again here. The
    /// accent comes through <see cref="SetAccent"/>.
    /// </summary>
    private void ApplySurfaceProfile(GraphicsProfile profile)
    {
        var palette = DesktopPalette.Current;
        _plateShadow.Color = TokenColor(palette.Shadow, 0xC4);
        _rimStopTop.Color = TokenColor(palette.Catchlight, 0x38);
        _rimStopMid.Color = TokenColor(palette.Hairline, 0x1E);
        _rimStopEdge.Color = TokenColor(palette.Hairline, 0x0C);
        _hubRingBrush.Color = TokenColor(palette.Divider, 0x1E);
        _chipBgRest.Color = TokenColor(palette.GlassBase, 0xCC);
        _chipBgFocused.Color = TokenColor(palette.GlassElevated, 0xF0);
        _chipBorderRest.Color = TokenColor(palette.Hairline, 0x26);
        _chipBorderHover.Color = TokenColor(palette.HairlineHover, 0x60);
        _fallbackForeground.Color = TokenColor(palette.TextPrimary, 0xEC);
        _plateLayer.Shadow = profile.Shadows != ShadowMode.Off ? _plateShadow : null;
        if (profile.Glass)
        {
            _plateStopTop.Color = TokenColor(DesktopPalette.Current.GlassElevated, 0xEA);
            _plateStopMid.Color = TokenColor(DesktopPalette.Current.GlassBase, 0xE2);
            _plateStopEdge.Color = TokenColor(DesktopPalette.Current.WallpaperTop, 0xDC);
        }
        else
        {
            // Transparency effects off / Performance mode: keep a crisp, high-contrast dark surface.
            _plateStopTop.Color = TokenColor(DesktopPalette.Current.GlassElevated, 0xF8);
            _plateStopMid.Color = TokenColor(DesktopPalette.Current.GlassBase, 0xF6);
            _plateStopEdge.Color = TokenColor(DesktopPalette.Current.WallpaperTop, 0xF4);
        }
    }

    // ---- Items ----

    private const string Translation = "Translation", Scale = "Scale", OpacityAnimation = "Opacity";

    private Item CreateItem(TaskWindow window, double rasterScale)
    {
        float size = _metrics.IconSize;
        var chip = new Border
        {
            Width = size,
            Height = size,
            CornerRadius = new CornerRadius(Math.Round(size * .27)),
            Background = _chipBgRest,
            BorderBrush = _chipBorderRest,
            BorderThickness = RestBorder,
        };
        var content = new Grid();
        string initials = string.Concat(window.Title.Split(' ', StringSplitOptions.RemoveEmptyEntries).Take(2).Select(part => part[0])).ToUpperInvariant();
        var fallback = new TextBlock
        {
            Text = initials,
            FontSize = size * .32,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            Foreground = _fallbackForeground,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Opacity = .9,
        };
        var image = new Image { Width = size * .64, Height = size * .64, Stretch = Stretch.Uniform, Opacity = 0 };
        content.Children.Add(fallback);
        content.Children.Add(image);
        chip.Child = content;
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(chip, window.Title);

        var properties = _graphics.Compositor.CreatePropertySet();
        properties.InsertScalar("Theta", 0);
        properties.InsertScalar("Pop", 1);
        properties.InsertScalar("Alpha", 0);
        properties.InsertScalar("Hover", 0);
        _ = LoadIconAsync(window.IconSource, image, fallback, (int)Math.Ceiling(size * .64 * Math.Max(1, rasterScale)));
        return new Item(chip, properties, chip);
    }

    internal static async Task LoadIconAsync(string? source, Image image, TextBlock fallback, int pixels)
    {
        var icon = await ShellIcons.GetAsync(source, Math.Clamp(pixels, 32, 256));
        if (icon is null || image.XamlRoot is null)
            return;
        var bitmap = new WriteableBitmap(icon.Width, icon.Height);
        using (var stream = bitmap.PixelBuffer.AsStream())
            await stream.WriteAsync(icon.Bgra);
        bitmap.Invalidate();
        image.Source = bitmap;
        fallback.Visibility = Visibility.Collapsed;
        if (Motion.Enabled)
            Motion.Enter(image, Vector3.Zero, 140, fromScale: .88f);
        image.Opacity = 1;
    }

    private void Place(Item item)
    {
        float size = _metrics.IconSize;
        item.Element.Width = size;
        item.Element.Height = size;
        item.Chip.CornerRadius = new CornerRadius(Math.Round(size * .27));
        Canvas.SetLeft(item.Element, _center.X - size / 2f);
        Canvas.SetTop(item.Element, _center.Y - size / 2f);
        item.Element.CenterPoint = new Vector3(size / 2f, size / 2f, 0);
        if (item.Chip.Child is Grid grid)
        {
            foreach (var child in grid.Children.OfType<Image>())
            {
                child.Width = size * .64;
                child.Height = size * .64;
                child.CenterPoint = new Vector3(size * .32f, size * .32f, 0);
            }
        }
    }

    /// <summary>
    /// Position, scale and opacity follow the ring angle through expressions. The emphasis curve is the one in
    /// <see cref="RingLayout.Emphasis"/>, so the tests describe what is drawn.
    /// </summary>
    private void Bind(Item item)
    {
        var compositor = _graphics.Compositor;
        // Constants go in as parameters, never formatted into the text: the expression parser wants invariant numbers.
        const string Phase = "((item.Theta - ring.Angle) * radians)";
        const string Emphasis = "Pow((Cos(" + Phase + ") + 1) * 0.5, falloff)";

        var translation = compositor.CreateExpressionAnimation(
            "Vector3(ring.Radius * ring.Open * Sin(" + Phase + "), -ring.Radius * ring.Open * Cos(" + Phase + "), 0)");
        translation.Target = Translation;
        Reference(translation, item);
        item.Element.StartAnimation(translation);

        var scale = compositor.CreateExpressionAnimation(
            "Vector3(1, 1, 0) * ((minScale + scaleRange * " + Emphasis + ") * item.Pop * (1 + 0.14 * Max(item.Hover, 0))) + Vector3(0, 0, 1)");
        scale.Target = Scale;
        Reference(scale, item);
        item.Element.StartAnimation(scale);

        var opacity = compositor.CreateExpressionAnimation(
            "Clamp(Max(minOpacity + opacityRange * " + Emphasis + ", Clamp(item.Hover, 0, 1)) * Clamp(item.Alpha, 0, 1), 0, 1)");
        opacity.Target = OpacityAnimation;
        Reference(opacity, item);
        item.Element.StartAnimation(opacity);
    }

    private void Reference(ExpressionAnimation animation, Item item)
    {
        animation.SetReferenceParameter("ring", _ring);
        animation.SetReferenceParameter("item", item.Properties);
        animation.SetScalarParameter("radians", Radians);
        animation.SetScalarParameter("falloff", RingLayout.Falloff);
        animation.SetScalarParameter("minScale", RingLayout.MinScale);
        animation.SetScalarParameter("scaleRange", RingLayout.MaxScale - RingLayout.MinScale);
        animation.SetScalarParameter("minOpacity", RingLayout.MinOpacity);
        animation.SetScalarParameter("opacityRange", 1 - RingLayout.MinOpacity);
    }

    /// <summary>
    /// Swaps cached Blue Space brushes for focused, 12-o'clock-under-hover, and rest states.
    /// Zero allocations and layout-free.
    /// </summary>
    private void UpdateChips()
    {
        int focused = Focused;
        for (int index = 0; index < _items.Count; index++)
        {
            bool isFocused = index == focused;
            bool isSelectedBehindHover = !isFocused && index == _selected;
            var chip = _items[index].Chip;
            chip.Background = isFocused ? _chipBgFocused : _chipBgRest;
            chip.BorderBrush = isFocused ? _chipBorderAccent : isSelectedBehindHover ? _chipBorderHover : _chipBorderRest;
            chip.BorderThickness = isFocused ? FocusedBorder : isSelectedBehindHover ? SelectedBehindHoverBorder : RestBorder;
            // Keep the focused chip above its neighbors while they pass during a turn.
            Canvas.SetZIndex(_items[index].Element, isFocused ? 100 : isSelectedBehindHover ? 50 : 0);
        }
    }

    /// <summary>
    /// The icon under a point in the stage, or -1. Hit boxes use resting target angles and scales so hover
    /// emphasis never shifts the geometry. Clicks favor the focused icon, which is drawn in front.
    /// </summary>
    public int ItemAt(Vector2 point, bool forClick = false)
    {
        int foreground = forClick ? Focused : _selected;
        float best = float.MaxValue;
        int found = -1;
        for (int index = 0; index < _items.Count; index++)
        {
            float theta = _items[index].Theta;
            float phase = (theta - _angle) * Radians;
            var position = _center + new Vector2(_metrics.Radius * MathF.Sin(phase), -_metrics.Radius * MathF.Cos(phase));
            float scale = RingLayout.ScaleAt(theta - _angle);
            float halfEdge = MathF.Max(_metrics.IconSize * scale / 2f, 22f);
            var offset = Vector2.Abs(point - position);
            if (offset.X > halfEdge || offset.Y > halfEdge)
                continue;
            if (index == foreground)
                return index;
            float distance = offset.LengthSquared();
            if (index == _selected || (distance < best && (found < 0 || found != _selected)))
            {
                best = distance;
                found = index;
            }
        }
        return found;
    }

    private static WinColor TokenColor(string hex, byte alpha)
    {
        var (r, g, b) = BlueSpaceTokens.Rgb(hex);
        return WinColor.FromArgb(alpha, r, g, b);
    }

    private static WinColor BlendHairlineWithAccent(WinColor accent)
    {
        var (hr, hg, hb) = BlueSpaceTokens.Rgb(DesktopPalette.Current.Hairline);
        byte r = (byte)((hr * 7 + accent.R * 3) / 10);
        byte g = (byte)((hg * 7 + accent.G * 3) / 10);
        byte b = (byte)((hb * 7 + accent.B * 3) / 10);
        return WinColor.FromArgb(0x34, r, g, b);
    }
}
