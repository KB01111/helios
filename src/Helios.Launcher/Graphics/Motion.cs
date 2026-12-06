using System.Numerics;
using Helios.Library;
using Microsoft.UI.Composition;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Helios's animation vocabulary. Everything runs on the compositor, off the UI thread, and every animation is
/// interruptible: starting a new one on the same property retargets from wherever the element is right now, so
/// fast keyboard, mouse or controller input never queues transitions up.
/// </summary>
internal static class Motion
{
    private static Compositor? _compositor;
    private static CompositionEasingFunction? _out, _in, _inOut, _overshoot, _expo, _decelerate;
    private static ScalarKeyFrameAnimation? _opacitySnap;
    private static MotionCurve _curve = MotionCurve.Fluent;
    private static double _durationScale = 1;

    // Animations are templates: StartAnimation copies them, so one object per spring shape serves every element.
    // Tiles retarget springs on every hover and focus change; reusing the templates avoids a pair of composition
    // objects (and their finalizers) per event.
    private static readonly Dictionary<(string Target, float Damping, double Period), SpringVector3NaturalMotionAnimation> Springs = [];
    private static readonly Dictionary<(float Damping, double Period), SpringScalarNaturalMotionAnimation> ScalarSprings = [];

    // One-shot delays reuse idle timers instead of creating a WinRT timer per call.
    private static readonly Stack<DispatcherQueueTimer> IdleTimers = new();

    // Pending timers must stay rooted: nothing else references them, and a collected timer never fires, which would
    // strand every completion (window hides, list rebuilds) waiting on it.
    private static readonly HashSet<DispatcherQueueTimer> PendingTimers = [];

    /// <summary>False when Windows Animation effects are off. Callers then jump straight to the final state.</summary>
    internal static bool Enabled { get; set; } = true;

    /// <summary>Settings > Motion > Animation speed: multiplies every duration, delay and spring period.</summary>
    internal static double DurationScale
    {
        get => _durationScale;
        set
        {
            if (_durationScale == value)
                return;
            _durationScale = value;
            Springs.Clear();
            ScalarSprings.Clear();
        }
    }

    /// <summary>The emphasized curve for big arrivals: a long, decelerating glide that lands without a bump.</summary>
    internal static CompositionEasingFunction EaseOutExpo => _expo ??= Compositor.CreateCubicBezierEasingFunction(new(.19f, 1f), new(.22f, 1f));

    internal static Compositor Compositor => _compositor ??= CompositionTarget.GetCompositorForCurrentThread();

    /// <summary>
    /// Settings > Motion > Motion curve: the easing every arrival uses. Exits, fades and ambient layers keep their own
    /// curves, so a bouncy setting never makes the background wobble or text flicker.
    /// </summary>
    internal static MotionCurve Curve
    {
        get => _curve;
        set
        {
            if (_curve == value)
                return;
            _curve = value;
            _out = null;
        }
    }

    /// <summary>The arrival curve chosen in Settings: Fluent's decelerate curve unless the person picked another.</summary>
    internal static CompositionEasingFunction EaseOut => _out ??= CurveFunction(_curve);

    /// <summary>Fast start, long soft landing, whatever the Motion curve setting: for fades and ambient layers.</summary>
    internal static CompositionEasingFunction Decelerate => _decelerate ??= Compositor.CreateCubicBezierEasingFunction(new(.16f, 1f), new(.3f, 1f));

    /// <summary>
    /// The WinUI Gallery's easing functions (Back, Bounce, Circle, Elastic, Exponential, Sine) as composition curves.
    /// All of them ease out: things arrive with character and never start with a jolt.
    /// </summary>
    internal static CompositionEasingFunction CurveFunction(MotionCurve curve)
    {
        var compositor = Compositor;
        const CompositionEasingFunctionMode mode = CompositionEasingFunctionMode.Out;
        return curve switch
        {
            MotionCurve.Gentle => CompositionEasingFunction.CreateSineEasingFunction(compositor, mode),
            MotionCurve.Expressive => CompositionEasingFunction.CreateBackEasingFunction(compositor, mode, .45f),
            MotionCurve.Springy => CompositionEasingFunction.CreateElasticEasingFunction(compositor, mode, 1, 5),
            MotionCurve.Bouncy => CompositionEasingFunction.CreateBounceEasingFunction(compositor, mode, 2, 3),
            MotionCurve.Crisp => CompositionEasingFunction.CreateExponentialEasingFunction(compositor, mode, 8),
            _ => Decelerate,
        };
    }
    internal static CompositionEasingFunction EaseIn => _in ??= Compositor.CreateCubicBezierEasingFunction(new(.5f, 0f), new(.75f, 0f));
    internal static CompositionEasingFunction EaseInOut => _inOut ??= Compositor.CreateCubicBezierEasingFunction(new(.65f, 0f), new(.35f, 1f));

    /// <summary>Lands a little past the target and settles back: for things that pop into place.</summary>
    internal static CompositionEasingFunction Overshoot => _overshoot ??= Compositor.CreateCubicBezierEasingFunction(new(.34f, 1.56f), new(.64f, 1f));

    /// <summary>
    /// Brings an element in from an offset (and optionally a scale) while it fades up. The final values are pinned
    /// first, so a skipped or interrupted animation always lands in the right place.
    /// </summary>
    internal static void Enter(UIElement element, Vector3 offset, double durationMs = 420, double delayMs = 0,
        float fromOpacity = 0, float fromScale = 1, bool useWorkDesktopClamp = true)
    {
        element.Translation = Vector3.Zero;
        if (fromScale != 1)
            element.Scale = Vector3.One;
        if (!Enabled)
        {
            SnapOpacity(element, 1);
            return;
        }
        element.Opacity = 1;

        var compositor = Compositor;
        var duration = useWorkDesktopClamp ? Transition(durationMs) : Ms(durationMs);
        var opacity = compositor.CreateScalarKeyFrameAnimation();
        opacity.Target = "Opacity";
        opacity.InsertKeyFrame(0, fromOpacity);
        opacity.InsertKeyFrame(1, 1, Decelerate);
        opacity.Duration = useWorkDesktopClamp ? Transition(durationMs * .75) : Ms(durationMs * .75);
        Delay(opacity, delayMs);
        element.StartAnimation(opacity);

        if (offset != Vector3.Zero)
        {
            var move = compositor.CreateVector3KeyFrameAnimation();
            move.Target = "Translation";
            move.InsertKeyFrame(0, offset);
            move.InsertKeyFrame(1, Vector3.Zero, EaseOut);
            move.Duration = duration;
            Delay(move, delayMs);
            element.StartAnimation(move);
        }

        if (fromScale != 1)
        {
            var scale = compositor.CreateVector3KeyFrameAnimation();
            scale.Target = "Scale";
            scale.InsertKeyFrame(0, new Vector3(fromScale, fromScale, 1));
            scale.InsertKeyFrame(1, Vector3.One, EaseOut);
            scale.Duration = duration;
            Delay(scale, delayMs);
            element.StartAnimation(scale);
        }
    }

    /// <summary>Fades an element out toward an offset, then runs <paramref name="completed"/> on the UI thread.</summary>
    internal static void Exit(UIElement element, Vector3 offset, double durationMs, Action completed,
        bool useWorkDesktopClamp = true)
    {
        if (!Enabled)
        {
            completed();
            return;
        }
        var duration = useWorkDesktopClamp ? Transition(durationMs) : Ms(durationMs);
        var compositor = Compositor;
        var opacity = compositor.CreateScalarKeyFrameAnimation();
        opacity.Target = "Opacity";
        opacity.InsertKeyFrame(1, 0, EaseIn);
        opacity.Duration = duration;
        element.StartAnimation(opacity);
        if (offset != Vector3.Zero)
        {
            var move = compositor.CreateVector3KeyFrameAnimation();
            move.Target = "Translation";
            move.InsertKeyFrame(1, offset, EaseIn);
            move.Duration = duration;
            element.StartAnimation(move);
        }
        After(duration, completed);
    }

    /// <summary>Staggers a set of elements in, a few dozen milliseconds apart, like a console shelf settling.</summary>
    internal static void Stagger(IEnumerable<UIElement> elements, Vector3 offset, double stepMs = 34, double durationMs = 460,
        double startMs = 0, int limit = 14, float fromScale = 1, float fromOpacity = 0)
    {
        int index = 0;
        foreach (var element in elements)
        {
            if (index >= limit)
            {
                // Off-screen or late items just appear; animating dozens of them would only cost GPU time.
                element.Opacity = 1;
                element.Translation = Vector3.Zero;
                continue;
            }
            Enter(element, offset, durationMs, startMs + index * stepMs, fromOpacity, fromScale);
            index++;
        }
    }

    /// <summary>Springs Scale toward a value. Springs carry their velocity, so retargeting mid-flight feels physical.</summary>
    internal static void SpringScale(UIElement element, float scale, float damping = .62f, double periodMs = 42)
    {
        var target = new Vector3(scale, scale, 1);
        if (!Enabled)
        {
            element.Scale = target;
            return;
        }
        var spring = Spring("Scale", damping, periodMs);
        spring.FinalValue = target;
        element.StartAnimation(spring);
    }

    /// <summary>Animates an element's opacity from wherever it is now.</summary>
    internal static void Fade(UIElement element, float to, double durationMs, bool useWorkDesktopClamp = true)
    {
        if (!Enabled)
        {
            SnapOpacity(element, to);
            return;
        }
        var opacity = Compositor.CreateScalarKeyFrameAnimation();
        opacity.Target = "Opacity";
        opacity.InsertKeyFrame(1, to, Decelerate);
        opacity.Duration = useWorkDesktopClamp ? Transition(durationMs) : Ms(durationMs);
        element.StartAnimation(opacity);
    }

    /// <summary>
    /// Snaps an element's opacity immediately on both XAML and the compositor without calling
    /// <c>ElementCompositionPreview.GetElementVisual</c> (which permanently forbids XAML <c>Scale</c> and
    /// <c>Translation</c> facades on that element). Safely overrides a completed <see cref="Fade"/> or <see cref="Exit"/>
    /// animation whose compositor opacity differs from the unchanged XAML <c>Opacity</c> dependency property.
    /// </summary>
    internal static void SnapOpacity(UIElement element, double opacity)
    {
        var snap = _opacitySnap ??= CreateOpacitySnap();
        float value = (float)opacity;
        snap.InsertKeyFrame(0, value);
        snap.InsertKeyFrame(1, value);
        element.StopAnimation(snap);
        if (element.Opacity == opacity)
            element.Opacity = opacity > .5 ? opacity - .001 : opacity + .001;
        element.Opacity = opacity;
        element.StartAnimation(snap);
    }

    private static ScalarKeyFrameAnimation CreateOpacitySnap()
    {
        var animation = Compositor.CreateScalarKeyFrameAnimation();
        animation.Target = "Opacity";
        animation.Duration = TimeSpan.FromMilliseconds(1);
        return animation;
    }

    internal static void SpringTranslation(UIElement element, Vector3 target, float damping = .7f, double periodMs = 45)
    {
        if (!Enabled)
        {
            element.Translation = target;
            return;
        }
        var spring = Spring("Translation", damping, periodMs);
        spring.FinalValue = target;
        element.StartAnimation(spring);
    }

    private static SpringVector3NaturalMotionAnimation Spring(string target, float damping, double periodMs)
    {
        if (Springs.TryGetValue((target, damping, periodMs), out var spring))
            return spring;
        spring = Compositor.CreateSpringVector3Animation();
        spring.Target = target;
        spring.DampingRatio = damping;
        spring.Period = Ms(periodMs);
        if (Springs.Count < 32)
            Springs[(target, damping, periodMs)] = spring;
        return spring;
    }

    /// <summary>Settles an element from a slight zoom to its natural size, leaving its opacity alone.</summary>
    internal static void Settle(UIElement element, float fromScale, double durationMs)
    {
        element.Scale = Vector3.One;
        if (!Enabled)
            return;
        var scale = Compositor.CreateVector3KeyFrameAnimation();
        scale.Target = "Scale";
        scale.InsertKeyFrame(0, new Vector3(fromScale, fromScale, 1));
        scale.InsertKeyFrame(1, Vector3.One, EaseOut);
        scale.Duration = Transition(durationMs);
        element.StartAnimation(scale);
    }

    /// <summary>A quick celebratory bump, for favorites and confirmations. The element's CenterPoint must be set.</summary>
    internal static void Pop(UIElement element, float peak = 1.32f)
    {
        if (!Enabled)
            return;
        var pop = Compositor.CreateVector3KeyFrameAnimation();
        pop.Target = "Scale";
        pop.InsertKeyFrame(0, Vector3.One);
        pop.InsertKeyFrame(.35f, new Vector3(peak, peak, 1), EaseOut);
        pop.InsertKeyFrame(1, Vector3.One, EaseInOut);
        pop.Duration = Transition(420);
        element.StartAnimation(pop);
    }

    /// <summary>
    /// A launch hop, like a dock icon answering a click: up, down, and a smaller second hop, landing where it started.
    /// Drives Translation directly, so use it on an element nothing else translates.
    /// </summary>
    internal static void Hop(UIElement element, float height = 12)
    {
        element.Translation = Vector3.Zero;
        if (!Enabled)
            return;
        var hop = Compositor.CreateVector3KeyFrameAnimation();
        hop.Target = "Translation";
        hop.InsertKeyFrame(0, Vector3.Zero);
        hop.InsertKeyFrame(.28f, new Vector3(0, -height, 0), Decelerate);
        hop.InsertKeyFrame(.56f, Vector3.Zero, EaseIn);
        hop.InsertKeyFrame(.76f, new Vector3(0, -height * .35f, 0), Decelerate);
        hop.InsertKeyFrame(1, Vector3.Zero, EaseIn);
        hop.Duration = Transition(620);
        element.StartAnimation(hop);
    }

    /// <summary>Animates a composition object's property, for visuals and brushes that are not XAML elements.</summary>
    internal static void Scalar(CompositionObject target, string property, float to, double durationMs, CompositionEasingFunction? easing = null, double delayMs = 0)
    {
        var animation = Compositor.CreateScalarKeyFrameAnimation();
        animation.InsertKeyFrame(1, to, easing ?? EaseOut);
        animation.Duration = Transition(durationMs);
        Delay(animation, delayMs);
        target.StartAnimation(property, animation);
    }

    /// <summary>
    /// Animates a composition object's scalar property cleanly from <paramref name="from"/> to <paramref name="to"/>,
    /// inserting both endpoints so delayed or retargeted animations never flash a stale value before starting.
    /// Set <paramref name="useWorkDesktopClamp"/> to false for short micro-fades and fast exits that must remain
    /// quicker than entrances even on the Work desktop.
    /// </summary>
    internal static void ScalarFrom(CompositionObject target, string property, float from, float to, double durationMs,
        CompositionEasingFunction? easing = null, double delayMs = 0, bool useWorkDesktopClamp = true)
    {
        if (!Enabled)
        {
            target.StopAnimation(property);
            if (target is CompositionPropertySet properties)
                properties.InsertScalar(property, to);
            return;
        }
        var animation = Compositor.CreateScalarKeyFrameAnimation();
        animation.InsertKeyFrame(0, from);
        animation.InsertKeyFrame(1, to, easing ?? EaseOut);
        animation.Duration = useWorkDesktopClamp ? Transition(durationMs) : Ms(durationMs);
        Delay(animation, delayMs);
        target.StartAnimation(property, animation);
    }

    /// <summary>
    /// Animates a composition scalar property from its live value to <paramref name="to"/> using <see cref="Ms"/>
    /// directly (without the Work desktop's 120 ms floor), for crisp micro-fades and fast exits.
    /// </summary>
    internal static void ScalarFast(CompositionObject target, string property, float to, double durationMs,
        CompositionEasingFunction? easing = null, double delayMs = 0)
    {
        if (!Enabled)
        {
            target.StopAnimation(property);
            if (target is CompositionPropertySet properties)
                properties.InsertScalar(property, to);
            return;
        }
        var animation = Compositor.CreateScalarKeyFrameAnimation();
        animation.InsertKeyFrame(1, to, easing ?? EaseOut);
        animation.Duration = Ms(durationMs);
        Delay(animation, delayMs);
        target.StartAnimation(property, animation);
    }

    /// <summary>
    /// Springs a composition scalar property toward <paramref name="to"/> using a cached, critically-near-damped spring
    /// template. Springs carry their velocity, so rapid retargeting stays smooth and instantaneous. Respects
    /// <see cref="Enabled"/>, <see cref="DurationScale"/>, and <see cref="Curve"/> (when <paramref name="respectCurve"/>
    /// is true). When motion is disabled, stops any active animation and snaps <see cref="CompositionPropertySet"/>
    /// scalars directly to <paramref name="to"/>.
    /// </summary>
    internal static void SpringScalar(CompositionObject target, string property, float to,
        float damping = .76f, double periodMs = 38, bool respectCurve = true)
    {
        if (!Enabled)
        {
            target.StopAnimation(property);
            if (target is CompositionPropertySet properties)
                properties.InsertScalar(property, to);
            return;
        }
        var (effectiveDamping, effectivePeriod) = respectCurve ? TuneSpring(damping, periodMs) : (damping, periodMs);
        var spring = GetScalarSpring(effectiveDamping, effectivePeriod);
        spring.FinalValue = to;
        target.StartAnimation(property, spring);
    }

    private static (float Damping, double PeriodMs) TuneSpring(float damping, double periodMs) => _curve switch
    {
        MotionCurve.Gentle => (Math.Clamp(damping + .14f, .55f, 1f), periodMs * 1.12),
        MotionCurve.Crisp => (Math.Clamp(damping + .08f, .55f, .96f), periodMs * .88),
        MotionCurve.Expressive => (Math.Clamp(damping - .06f, .56f, .96f), periodMs),
        MotionCurve.Springy => (Math.Clamp(damping - .12f, .52f, .96f), periodMs * 1.04),
        MotionCurve.Bouncy => (Math.Clamp(damping - .16f, .48f, .96f), periodMs * 1.06),
        _ => (damping, periodMs),
    };

    private static SpringScalarNaturalMotionAnimation GetScalarSpring(float damping, double periodMs)
    {
        float keyDamping = MathF.Round(damping, 3);
        double keyPeriod = Math.Round(periodMs, 1);
        if (ScalarSprings.TryGetValue((keyDamping, keyPeriod), out var spring))
            return spring;
        spring = Compositor.CreateSpringScalarAnimation();
        spring.DampingRatio = keyDamping;
        spring.Period = Ms(keyPeriod);
        if (ScalarSprings.Count < 32)
            ScalarSprings[(keyDamping, keyPeriod)] = spring;
        return spring;
    }

    internal static void After(double durationMs, Action action) => After(Ms(durationMs), action);

    internal static void After(TimeSpan duration, Action action)
    {
        var timer = IdleTimers.Count > 0 ? IdleTimers.Pop() : DispatcherQueue.GetForCurrentThread().CreateTimer();
        timer.Interval = duration;
        timer.IsRepeating = false;
        void Tick(DispatcherQueueTimer sender, object _)
        {
            sender.Stop();
            sender.Tick -= Tick;
            PendingTimers.Remove(sender);
            if (IdleTimers.Count < 16)
                IdleTimers.Push(sender);
            action();
        }
        timer.Tick += Tick;
        PendingTimers.Add(timer);
        timer.Start();
    }

    /// <summary>A duration in milliseconds, scaled by the Animation speed setting.</summary>
    internal static TimeSpan Ms(double milliseconds) => TimeSpan.FromMilliseconds(Math.Max(1, milliseconds * DurationScale));

    /// <summary>
    /// True while the Work desktop shows. Its UI transitions are held to 120–220 ms so the desktop answers instantly;
    /// the console keeps its longer arrivals.
    /// </summary>
    internal static bool WorkDesktop { get; set; }

    /// <summary>
    /// The length of a UI transition (fades, moves, scales; not spring periods or delays): scaled by the Animation speed
    /// setting and, on the Work desktop, held to <see cref="Helios.Library.DesktopFeel.MinTransitionMs"/>–
    /// <see cref="Helios.Library.DesktopFeel.MaxTransitionMs"/>.
    /// </summary>
    internal static TimeSpan Transition(double milliseconds) =>
        TimeSpan.FromMilliseconds(Helios.Library.DesktopFeel.TransitionMs(milliseconds, DurationScale, WorkDesktop));

    private static void Delay(KeyFrameAnimation animation, double delayMs)
    {
        if (delayMs <= 0)
            return;
        animation.DelayTime = Ms(delayMs);
        animation.DelayBehavior = AnimationDelayBehavior.SetInitialValueBeforeDelay;
    }
}
