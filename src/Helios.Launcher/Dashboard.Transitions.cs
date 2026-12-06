using System.Numerics;
using Helios.Library;
using Helios_Launcher.Graphics;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Helios_Launcher;

/// <summary>
/// Where the WinUI Gallery's animation features meet the shell (see <see cref="ShellTransitions"/>):
/// <list type="bullet">
/// <item>Theme transitions on the dock's running apps, the workspace pills and the widget column.</item>
/// <item>Implicit Offset animations (composition interop) on desktop icons, so they reflow instead of jumping.</item>
/// <item>Implicit show and hide animations on the empty-desktop message.</item>
/// <item>Implicit Opacity and Scale transitions that let the desktop recede behind the Control Center and palette.</item>
/// <item>Scroll-linked parallax: the backdrop drifts behind scrolling pages through a composition expression, and a
/// ParallaxView moves a game's art inside its frame on the Details page.</item>
/// <item>The Motion curve preview in Settings, which plays the chosen easing function.</item>
/// </list>
/// </summary>
public sealed partial class Dashboard
{
    private void InitializeTransitions()
    {
        ShellTransitions.ThemeChildren(DockApps, ShellTransitions.Theme.AddDelete, ShellTransitions.Theme.Reposition);
        // Selecting a workspace widens its pill to show the name; the reposition transition slides its neighbors aside.
        ShellTransitions.ThemeChildren(WorkspacePills, ShellTransitions.Theme.Reposition);
        // A widget that comes or goes (media starts or stops, a switch in Settings) lets the others slide into place.
        ShellTransitions.ThemeChildren(DesktopWidgets, ShellTransitions.Theme.Reposition);
        ShellTransitions.ThemeChildren(WorkspaceWidgets, ShellTransitions.Theme.AddDelete, ShellTransitions.Theme.Reposition);

        DesktopIcons.ElementPrepared += (_, args) =>
        {
            if (args.Element is FrameworkElement element)
                ShellTransitions.FollowLayoutWhenPlaced(element);
        };
        DesktopIcons.ElementClearing += (_, args) => ShellTransitions.StopFollowing(args.Element);

        ShellTransitions.ShowHide(DesktopEmpty, rise: 14);

        ShellTransitions.SmoothProperties(DesktopArea, ShellTransitions.Smooth.Opacity | ShellTransitions.Smooth.Scale, 320);
        DesktopArea.SizeChanged += (_, args) =>
            DesktopArea.CenterPoint = new Vector3((float)args.NewSize.Width / 2, (float)args.NewSize.Height / 2, 0);

        // The backdrop trails the page by a fifth of its scroll, so long lists feel layered rather than flat.
        ShellTransitions.ScrollParallax(BackdropHost, ContentScroll, factor: .2f, maxShift: 64);
        DetailsParallax.Source = ContentScroll;
        ShellTransitions.ParallaxShift(DetailsParallax, 72);

        CurvePreviewTrack.SizeChanged += (_, _) => PlaceCurveDot();
    }

    /// <summary>
    /// The desktop steps back while a panel is over it: it dims and shrinks a little, through implicit Opacity and Scale
    /// transitions, and comes forward again when the panel closes.
    /// </summary>
    private void RecedeDesktop(bool recede)
    {
        float scale = recede ? .975f : 1;
        DesktopArea.Opacity = recede ? .45 : 1;
        DesktopArea.Scale = new Vector3(scale, scale, 1);
    }

    /// <summary>The Work desktop arriving from another screen: its parts rise in, the container stays put.</summary>
    private void AnimateDesktopEntrance(Screen from)
    {
        var (offset, scale) = _preferences.Transition switch
        {
            TransitionStyle.Fade => (Vector3.Zero, 1f),
            TransitionStyle.Slide => (new Vector3(TabOrder(from) > TabOrder(Screen.Home) ? -40 : 40, 0, 0), 1f),
            _ => (new Vector3(0, 10, 0), from == Screen.Details ? 1.02f : .975f),
        };
        void Enter(FrameworkElement element)
        {
            if (element.Visibility != Visibility.Visible)
                return;
            element.CenterPoint = new Vector3((float)element.ActualWidth / 2, (float)element.ActualHeight / 3, 0);
            Motion.Enter(element, offset, 300, fromOpacity: 0, fromScale: scale);
        }
        Enter(WallClock);
        Enter(DesktopSurface);
        Enter(DesktopWidgetScroll);
    }

    private void AnimateShellHomeSwitch()
    {
        if (!AnimationsEnabled || IntroShowing || LaunchShowing)
            return;

        bool work = DesktopHome;
        var (offset, scale) = _preferences.Transition switch
        {
            TransitionStyle.Fade => (Vector3.Zero, 1f),
            TransitionStyle.Slide => (new Vector3(work ? -18 : 18, 0, 0), 1f),
            _ => (new Vector3(0, 6, 0), .988f),
        };
        void Enter(UIElement element) => Motion.Enter(element, offset, 240, fromOpacity: .72f, fromScale: scale);

        // The desktop container's opacity and scale also respond to overlays. Keep the entrance on its contents.
        if (work)
        {
            if (WallClock.Visibility == Visibility.Visible)
                Enter(WallClock);
            Enter(DesktopSurface);
            if (DesktopWidgetScroll.Visibility == Visibility.Visible)
                Enter(DesktopWidgetScroll);
        }
        else
            Enter(HomePane);

        var dock = work ? Dock : XboxDock;
        if (dock.Visibility == Visibility.Visible)
            Motion.Enter(dock, _preferences.Transition == TransitionStyle.Fade ? Vector3.Zero : new Vector3(0, 8, 0),
                220, fromOpacity: .72f);
    }

    // ---- Settings > Motion: the curve preview ----

    private const double CurveDotSize = 26;

    private void PlaceCurveDot()
    {
        CurvePreviewDot.StopAnimation(CurveAnimation(0));
        CurvePreviewDot.Translation = Vector3.Zero;
    }

    /// <summary>Plays the chosen Motion curve once: the dot travels the track the way things arrive on screen.</summary>
    private void PlayCurvePreview()
    {
        double travel = CurvePreviewTrack.ActualWidth - CurveDotSize - 12;
        if (travel <= 0 || !AnimationsEnabled)
            return;
        CurvePreviewDot.Translation = Vector3.Zero;
        CurvePreviewDot.StartAnimation(CurveAnimation((float)travel));
        CurvePreviewLabel.Text = $"{UiPreferences.Label(_preferences.Curve)} · {CurveDescription(_preferences.Curve)}";
    }

    private Vector3KeyFrameAnimation? _curveAnimation;

    private Vector3KeyFrameAnimation CurveAnimation(float travel)
    {
        _curveAnimation ??= Motion.Compositor.CreateVector3KeyFrameAnimation();
        var animation = _curveAnimation;
        animation.Target = "Translation";
        animation.InsertKeyFrame(0, Vector3.Zero);
        animation.InsertKeyFrame(1, new Vector3(travel, 0, 0), Motion.EaseOut);
        animation.Duration = Motion.Ms(900);
        return animation;
    }

    private static string CurveDescription(MotionCurve curve) => curve switch
    {
        MotionCurve.Gentle => "sine ease, calm and even",
        MotionCurve.Expressive => "back ease, overshoots a little and settles",
        MotionCurve.Springy => "elastic ease, one soft wobble",
        MotionCurve.Bouncy => "bounce ease, drops in and bounces",
        MotionCurve.Crisp => "exponential ease, arrives almost at once",
        _ => "fast start, long soft landing",
    };

    private void CurvePreviewClicked(object sender, RoutedEventArgs args) => PlayCurvePreview();
}
