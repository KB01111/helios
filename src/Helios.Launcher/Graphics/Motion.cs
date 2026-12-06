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
    private static MotionCurve _curve = MotionCurve.Fluent;

    // Animations are templates: StartAnimation copies them, so one object per spring shape serves every element.
    // Tiles retarget springs on every hover and focus change; reusing the templates avoids a pair of composition
    // objects (and their finalizers) per event.
    private static readonly Dictionary<(string Target, float Damping, double Period), SpringVector3NaturalMotionAnimation> Springs = [];

    // One-shot delays reuse idle timers instead of creating a WinRT timer per call.
    private static readonly Stack<DispatcherQueueTimer> IdleTimers = new();

    // Pending timers must stay rooted: nothing else references them, and a collected timer never fires, which would
    // strand every completion (window hides, list rebuilds) waiting on it.
    private static readonly HashSet<DispatcherQueueTimer> PendingTimers = [];

    /// <summary>False when Windows Animation effects are off. Callers then jump straight to the final state.</summary>
    internal static bool Enabled { get; set; } = true;

    /// <summary>Settings > Motion > Animation speed: multiplies every duration, delay and spring period.</summary>
    internal static double DurationScale { get; set; } = 1;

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
        float fromOpacity = 0, float fromScale = 1)
    {
        element.Opacity = 1;
        element.Translation = Vector3.Zero;
        if (fromScale != 1)
            element.Scale = Vector3.One;
        if (!Enabled)
            return;

        var compositor = Compositor;
        var opacity = compositor.CreateScalarKeyFrameAnimation();
        opacity.Target = "Opacity";
        opacity.InsertKeyFrame(0, fromOpacity);
        opacity.InsertKeyFrame(1, 1, Decelerate);
        opacity.Duration = Transition(durationMs * .75);
        Delay(opacity, delayMs);
        element.StartAnimation(opacity);

        if (offset != Vector3.Zero)
        {
            var move = compositor.CreateVector3KeyFrameAnimation();
            move.Target = "Translation";
            move.InsertKeyFrame(0, offset);
            move.InsertKeyFrame(1, Vector3.Zero, EaseOut);
            move.Duration = Transition(durationMs);
            Delay(move, delayMs);
            element.StartAnimation(move);
        }

        if (fromScale != 1)
        {
            var scale = compositor.CreateVector3KeyFrameAnimation();
            scale.Target = "Scale";
            scale.InsertKeyFrame(0, new Vector3(fromScale, fromScale, 1));
            scale.InsertKeyFrame(1, Vector3.One, EaseOut);
            scale.Duration = Transition(durationMs);
            Delay(scale, delayMs);
            element.StartAnimation(scale);
        }
    }

    /// <summary>Fades an element out toward an offset, then runs <paramref name="completed"/> on the UI thread.</summary>
    internal static void Exit(UIElement element, Vector3 offset, double durationMs, Action completed)
    {
        if (!Enabled)
        {
            completed();
            return;
        }
        var duration = Transition(durationMs);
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
    internal static void Fade(UIElement element, float to, double durationMs)
    {
        if (!Enabled)
        {
            element.Opacity = to;
            return;
        }
        var opacity = Compositor.CreateScalarKeyFrameAnimation();
        opacity.Target = "Opacity";
        opacity.InsertKeyFrame(1, to, Decelerate);
        opacity.Duration = Transition(durationMs);
        element.StartAnimation(opacity);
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
