# Motion: WinUI Gallery animation features in the Helios shell

Helios borrows five animation features from the [WinUI 3 Gallery](https://github.com/microsoft/WinUI-Gallery) and fits each one to an existing part of the shell. Everything respects Windows' **Animation effects** setting and **Settings → Motion** in Helios, and nothing runs while a game has the foreground.

| Gallery page | What Helios uses | Where |
| --- | --- | --- |
| `EasingFunction` | Composition easing functions: Back, Bounce, Elastic, Exponential and Sine, plus Fluent's cubic Bézier curve | `Motion.CurveFunction` and **Settings → Motion → Motion curve**, with a preview that plays the chosen curve. Every arrival animated through `Motion.EaseOut` follows it: page and card entrances, the switcher ring, tiles, frames. Fades, exits and the backdrop use `Motion.Decelerate` and `Motion.EaseIn`, so a bouncy curve never makes text flicker or the wallpaper wobble. |
| `ImplicitTransition` | `ScalarTransition`, `Vector3Transition` and `BrushTransition` on `UIElement` / `Border` / `Panel` | Dock icons lift under the pointer, and the running-app dot widens when an app opens a second window. The desktop dims and steps back behind the Control Center and the palette (`RecedeDesktop`). |
| `ThemeTransition` | `AddDeleteThemeTransition`, `RepositionThemeTransition` (staggered) in `ChildrenTransitions` | The dock's running apps (keyed by app so transitions see real arrivals and departures), the workspace pills, the desktop widget column, and workspace plugin widgets. |
| `XamlCompInterop` | `ElementCompositionPreview`: handout visuals with implicit `Offset` animations, implicit show/hide animations, and an expression over `GetScrollViewerManipulationPropertySet` | Desktop icons glide when they reflow. The empty-desktop message fades in and out. The backdrop trails `ContentScroll` at a fifth of its speed, capped at 64 px, entirely on the compositor. |
| `ParallaxView` | `ParallaxView` with `Source` set to the page's `ScrollViewer` | A game's art drifts inside its frame on the Details page. |

The shared code is `src/Helios.Launcher/Graphics/ShellTransitions.cs`; the places it is used are listed in `Dashboard.Transitions.cs`.

## Rules learned the hard way

- **A handout visual and the XAML facades cannot share an element.** After `ElementCompositionPreview.GetElementVisual(element)`, setting `element.Scale` or `element.Translation` throws `UnauthorizedAccessException` ("Calling Scale API is not allowed on this object"). `Motion` uses the facades, so composition interop goes on a different element. Desktop icons get a wrapper `Grid` in `DesktopIconTemplate`: the slot's visual follows layout and the button inside keeps the facades for the arrival stagger. `DesktopIconButton()` gets from a slot to its button.
- **Recycled ItemsRepeater elements must not animate their first placement.** `FollowLayoutWhenPlaced` turns the implicit `Offset` animation off when an element is prepared and back on after its first `LayoutUpdated`, so an element reused for another item never flies across the screen.
- **Theme transitions need stable children.** Rebuilding a panel with `Children.Clear()` makes every child "new", so an `AddDeleteThemeTransition` would replay on every refresh. The dock diffs by app key instead. The Control Center tiles are still rebuilt on each render, so they have no theme transitions.
- **Every registration is re-applied on change.** `ShellTransitions.Refresh()` runs whenever Animation effects, the speed, the curve or the layout switch changes. Turned off, implicit transitions become `null`, `ChildrenTransitions` is cleared, the implicit `Offset` collection is removed, and parallax shifts drop to zero.

## Taking it further in the Windows reskin

These are the next places where the same tools pay off, in order of value. None needs new infrastructure.

1. **Live windows as first-class shell surfaces.** The frames switcher already scrolls DWM thumbnails through one compositor property set. Bring the same expression approach to tiling: when `WindowTiler` moves windows, animate a DWM-thumbnail stand-in from the old rectangle to the new one with `Motion.EaseOut` and reveal the real window when it lands. This avoids per-frame `SetWindowPos`, which decision 8 in the [architecture](README.md) rules out.
2. **Connected animations between surfaces.** A dock icon → the app's window, a desktop icon → the launch splash, a game tile → Details. `ConnectedAnimationService` (Gallery: `ConnectedAnimation`) handles in-page hand-offs. Across windows (the switcher is its own window), use a shared composition property set the way `WindowFrames` does.
3. **Control Center tiles with in-place updates.** Keep one button per tile key and change only its state, so the disc's `BrushTransition` crossfades on/off and a `RepositionThemeTransition` handles tiles that appear (HDR on a new display).
4. **Bar islands that morph.** The Dynamic Island already grows out of the bar. Give the bar's activity pills `AddDeleteThemeTransition` and their island a `Vector3Transition` on Scale, so media starting or a plugin activity appearing reshapes the island instead of popping.
5. **Pointer-driven depth on widgets.** The Gallery's interop sample tilts cards toward the pointer with an expression on `PointerPositionPropertySet`. Apply it to the desktop widgets and the hero at Ultra quality only, and drop it while a controller is in use.
6. **Wallpaper parallax on the desktop itself.** The desktop scrolls icons horizontally (`DesktopScroll`). A second `ScrollParallax` registration on the clock and widgets column, at a smaller factor, would layer the desktop like a console home. Use a separate layer: `BackdropHost` already follows `ContentScroll`.
7. **Per-surface curves.** `MotionCurve` is global today. Let themes carry a curve (a `ConsoleTheme` field), so a playful theme can ship Bouncy while Focus mode stays Gentle.

## Making Helios the shell

**Settings → Gaming Mode → Use Helios instead of the Windows desktop** (`DesktopReplacement` in `Helios.Library`, tested in `DesktopReplacementTests`) is the one switch that makes Helios replace the Windows desktop:

- It writes `GamingHomeApp` = Helios and `StartupToGamingHome` = 1, and turns on the sign-in task. The previous values are saved in the `desktopReplacement` setting, so turning the switch off restores exactly what was there. Values changed in Windows Settings since are left alone.
- The package disables registry write virtualization (`desktop6:RegistryWriteVirtualization` with `rescap:unvirtualizedResources`). Without it, MSIX copies HKCU writes into a private hive and Windows never sees the selection.
- At a sign-in launch (`StartupTask` activation) with the switch on and Xbox mode off but available, `MainWindow.TakeOverDesktop` asks Windows for Xbox mode once and logs `replacement=enterXboxMode` to `activation.log`.
- On PCs without Xbox mode, `StartupToGamingHome` is left alone and the sign-in task opens Helios full screen.

The existing Xbox mode behavior then applies: full screen, the close guard, crash restart, the Alt+Tab takeover and tiling.
