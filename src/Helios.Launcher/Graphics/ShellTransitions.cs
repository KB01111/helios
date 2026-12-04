using System.Numerics;
using System.Runtime.CompilerServices;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media.Animation;

namespace Helios_Launcher.Graphics;

/// <summary>
/// Layout and property motion that XAML runs by itself, from the WinUI Gallery's animation pages:
/// <list type="bullet">
/// <item><b>Implicit transitions</b> (ImplicitTransition): setting Opacity, Scale, Translation, Rotation or a Border or
/// Panel background animates to the new value, so code just assigns values.</item>
/// <item><b>Theme transitions</b> (ThemeTransition): panels whose children come, go and move (the dock, the workspace
/// pills, the widget column) animate those changes with the system's own curves.</item>
/// <item><b>XAML and composition interop</b> (XamlCompInterop): implicit Offset animations on handout visuals, so items
/// that reflow (desktop icons in an ItemsRepeater, which takes no theme transitions) glide to their new place; implicit
/// show and hide animations for Visibility changes; and scroll-linked expressions for parallax.</item>
/// </list>
/// Everything follows Windows' Animation effects, the Animation speed and Motion curve settings and Settings > Motion >
/// Animate layout changes. Registered elements are re-applied when any of those change, and switched off entirely while
/// they are off, so nothing animates behind the person's back.
/// </summary>
internal static class ShellTransitions
{
    [Flags]
    internal enum Smooth
    {
        None = 0,
        Opacity = 1,
        Scale = 2,
        Translation = 4,
        Rotation = 8,
        /// <summary>Border, Panel or ContentPresenter backgrounds crossfade (BrushTransition).</summary>
        Background = 16,
    }

    internal enum Theme
    {
        /// <summary>Children slide to their new position when siblings grow, shrink, come or go.</summary>
        Reposition,
        /// <summary>Added children fade and scale in; removed ones fade out while the rest close the gap.</summary>
        AddDelete,
        /// <summary>Children rise in the first time the panel is shown.</summary>
        Entrance,
        /// <summary>Content swaps fade through.</summary>
        Content,
    }

    private sealed record Registration(WeakReference<UIElement> Element, Action<UIElement, bool> Apply);

    private static readonly List<Registration> Registered = [];
    // One registration per element and kind: recycled ItemsRepeater elements are prepared again and again.
    private static readonly ConditionalWeakTable<UIElement, HashSet<string>> Kinds = [];
    private static ImplicitAnimationCollection? _layout;

    /// <summary>Settings > Motion > Animate layout changes.</summary>
    internal static bool LayoutMotion { get; set; } = true;

    /// <summary>Settings > Motion > Parallax scrolling.</summary>
    internal static bool ParallaxScrolling { get; set; } = true;

    /// <summary>Layout motion runs: Windows animations are on and the person did not turn layout changes off.</summary>
    internal static bool Active => Motion.Enabled && LayoutMotion;

    /// <summary>Re-applies every registration after Animation effects, speed, curve or the layout switch changed.</summary>
    internal static void Refresh()
    {
        _layout = null;
        Registered.RemoveAll(registration => !registration.Element.TryGetTarget(out _));
        bool active = Active;
        foreach (var registration in Registered.ToArray())
            if (registration.Element.TryGetTarget(out var element))
                registration.Apply(element, active);
    }

    /// <summary>ImplicitTransition: assigning the given properties animates them.</summary>
    internal static void SmoothProperties(UIElement element, Smooth properties, double durationMs = 240) =>
        Register(element, "smooth", (target, on) =>
        {
            var duration = Motion.Transition(durationMs);
            if (properties.HasFlag(Smooth.Opacity))
                target.OpacityTransition = on ? new ScalarTransition { Duration = duration } : null;
            if (properties.HasFlag(Smooth.Rotation))
                target.RotationTransition = on ? new ScalarTransition { Duration = duration } : null;
            if (properties.HasFlag(Smooth.Scale))
                target.ScaleTransition = on
                    ? new Vector3Transition { Duration = duration, Components = Vector3TransitionComponents.X | Vector3TransitionComponents.Y }
                    : null;
            if (properties.HasFlag(Smooth.Translation))
                target.TranslationTransition = on
                    ? new Vector3Transition { Duration = duration, Components = Vector3TransitionComponents.X | Vector3TransitionComponents.Y }
                    : null;
            if (properties.HasFlag(Smooth.Background))
            {
                var brush = on ? new BrushTransition { Duration = duration } : null;
                switch (target)
                {
                    case Border border:
                        border.BackgroundTransition = brush;
                        break;
                    case Panel panel:
                        panel.BackgroundTransition = brush;
                        break;
                    case ContentPresenter presenter:
                        presenter.BackgroundTransition = brush;
                        break;
                }
            }
        });

    /// <summary>ThemeTransition: the panel's children animate as they come, go and move.</summary>
    internal static void ThemeChildren(Panel panel, params Theme[] kinds) =>
        Register(panel, "theme", (target, on) =>
        {
            var host = (Panel)target;
            if (!on)
            {
                host.ChildrenTransitions = null;
                return;
            }
            var transitions = new TransitionCollection();
            foreach (var kind in kinds)
                transitions.Add(kind switch
                {
                    // Staggering makes a row of icons ripple rather than jump as one block.
                    Theme.Reposition => new RepositionThemeTransition { IsStaggeringEnabled = true },
                    Theme.AddDelete => new AddDeleteThemeTransition(),
                    Theme.Entrance => new EntranceThemeTransition { IsStaggeringEnabled = true },
                    _ => new ContentThemeTransition(),
                });
            host.ChildrenTransitions = transitions;
        });

    /// <summary>
    /// XamlCompInterop: when layout moves the element (a window resize, a sibling removed, a workspace with different
    /// items), its composition visual glides from the old offset to the new one instead of jumping. Works inside
    /// ItemsRepeater, which has no ChildrenTransitions. Leaves the XAML Translation, Scale and Opacity facades free for
    /// <see cref="Motion"/>.
    /// </summary>
    internal static void FollowLayout(UIElement element) =>
        Register(element, "layout", (target, on) => ElementCompositionPreview.GetElementVisual(target).ImplicitAnimations = on ? LayoutAnimations : null);

    /// <summary>
    /// <see cref="FollowLayout"/> for a recycled ItemsRepeater element: off until its first arrange in the new slot,
    /// so an element reused for another item never flies across the screen from where it used to be.
    /// </summary>
    internal static void FollowLayoutWhenPlaced(FrameworkElement element)
    {
        var visual = ElementCompositionPreview.GetElementVisual(element);
        visual.ImplicitAnimations = null;
        // Registered even while layout motion is off, so turning it on later reaches this element too.
        void Placed(object? sender, object args)
        {
            element.LayoutUpdated -= Placed;
            FollowLayout(element);
        }
        element.LayoutUpdated += Placed;
    }

    /// <summary>Stops layout motion on an element leaving its slot (an ItemsRepeater element being recycled).</summary>
    internal static void StopFollowing(UIElement element) => ElementCompositionPreview.GetElementVisual(element).ImplicitAnimations = null;

    /// <summary>
    /// XamlCompInterop: fades (and optionally slides) the element in when it becomes visible and out when it is
    /// collapsed. XAML keeps a collapsing element on screen until its hide animation ends. Only for elements that
    /// <see cref="Motion"/> never animates, since both would drive the same visual's opacity.
    /// </summary>
    internal static void ShowHide(UIElement element, float rise = 10, double durationMs = 260) =>
        Register(element, "showhide", (target, on) =>
        {
            if (!on)
            {
                ElementCompositionPreview.SetImplicitShowAnimation(target, null);
                ElementCompositionPreview.SetImplicitHideAnimation(target, null);
                return;
            }
            var compositor = Motion.Compositor;
            var show = compositor.CreateAnimationGroup();
            show.Add(Scalar(compositor, "Opacity", 0, 1, durationMs, Motion.Decelerate));
            var hide = compositor.CreateAnimationGroup();
            hide.Add(Scalar(compositor, "Opacity", 1, 0, durationMs * .6, Motion.EaseIn));
            if (rise != 0)
            {
                ElementCompositionPreview.SetIsTranslationEnabled(target, true);
                show.Add(Vector(compositor, "Translation", new Vector3(0, rise, 0), Vector3.Zero, durationMs, Motion.EaseOut));
                hide.Add(Vector(compositor, "Translation", Vector3.Zero, new Vector3(0, rise / 2, 0), durationMs * .6, Motion.EaseIn));
            }
            ElementCompositionPreview.SetImplicitShowAnimation(target, show);
            ElementCompositionPreview.SetImplicitHideAnimation(target, hide);
        });

    /// <summary>
    /// XamlCompInterop: moves <paramref name="layer"/> at a fraction of <paramref name="scroller"/>'s scroll, up to
    /// <paramref name="maxShift"/> pixels, through an expression on the scroller's manipulation property set. Runs on
    /// the compositor, so a fast fling costs the UI thread nothing. The layer's Translation facade must be free.
    /// </summary>
    internal static void ScrollParallax(UIElement layer, ScrollViewer scroller, float factor, float maxShift) =>
        Register(layer, "scroll-parallax", (target, on) =>
        {
            target.StopAnimation(ParallaxTemplate(scroller, factor, maxShift));
            target.Translation = Vector3.Zero;
            if (Motion.Enabled && ParallaxScrolling)
                target.StartAnimation(ParallaxTemplate(scroller, factor, maxShift));
        });

    /// <summary>
    /// ParallaxView: the control shifts its child against its source's scroll. The shift drops to zero while parallax
    /// or Windows animations are off.
    /// </summary>
    internal static void ParallaxShift(ParallaxView view, double verticalShift) =>
        Register(view, "parallax-view", (target, _) => ((ParallaxView)target).VerticalShift = Motion.Enabled && ParallaxScrolling ? verticalShift : 0);

    private static readonly Dictionary<ScrollViewer, ExpressionAnimation> Parallax = [];

    private static ExpressionAnimation ParallaxTemplate(ScrollViewer scroller, float factor, float maxShift)
    {
        if (Parallax.TryGetValue(scroller, out var expression))
            return expression;
        var scroll = ElementCompositionPreview.GetScrollViewerManipulationPropertySet(scroller);
        // Translation.Y goes negative as content scrolls down; the layer follows at a fraction, clamped so a long
        // library never drags the backdrop off the screen.
        expression = Motion.Compositor.CreateExpressionAnimation("Vector3(0, Clamp(scroll.Translation.Y * factor, -maxShift, 0), 0)");
        expression.SetReferenceParameter("scroll", scroll);
        expression.SetScalarParameter("factor", factor);
        expression.SetScalarParameter("maxShift", maxShift);
        expression.Target = "Translation";
        Parallax[scroller] = expression;
        return expression;
    }

    private static ImplicitAnimationCollection LayoutAnimations
    {
        get
        {
            if (_layout is not null)
                return _layout;
            var compositor = Motion.Compositor;
            // "this.FinalValue" is the offset layout just assigned; the animation runs from wherever the visual is now.
            var offset = compositor.CreateVector3KeyFrameAnimation();
            offset.Target = "Offset";
            offset.InsertExpressionKeyFrame(1, "this.FinalValue", Motion.EaseOut);
            offset.Duration = Motion.Transition(380);
            _layout = compositor.CreateImplicitAnimationCollection();
            _layout["Offset"] = offset;
            return _layout;
        }
    }

    private static void Register(UIElement element, string kind, Action<UIElement, bool> apply)
    {
        if (!Kinds.GetOrCreateValue(element).Add(kind))
        {
            apply(element, Active); // Already tracked: just bring it up to date.
            return;
        }
        if (Registered.Count > 512)
            Registered.RemoveAll(registration => !registration.Element.TryGetTarget(out _));
        Registered.Add(new Registration(new WeakReference<UIElement>(element), apply));
        apply(element, Active);
    }

    private static ScalarKeyFrameAnimation Scalar(Compositor compositor, string target, float from, float to, double durationMs, CompositionEasingFunction easing)
    {
        var animation = compositor.CreateScalarKeyFrameAnimation();
        animation.Target = target;
        animation.InsertKeyFrame(0, from);
        animation.InsertKeyFrame(1, to, easing);
        animation.Duration = Motion.Transition(durationMs);
        return animation;
    }

    private static Vector3KeyFrameAnimation Vector(Compositor compositor, string target, Vector3 from, Vector3 to, double durationMs, CompositionEasingFunction easing)
    {
        var animation = compositor.CreateVector3KeyFrameAnimation();
        animation.Target = target;
        animation.InsertKeyFrame(0, from);
        animation.InsertKeyFrame(1, to, easing);
        animation.Duration = Motion.Transition(durationMs);
        return animation;
    }
}
