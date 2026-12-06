# Blue Space: the desktop look, and who draws what

This note is the audit that preceded the Blue Space overhaul (December 2026). It maps the rendering owner of
every surface, records where the two shells' tokens disagreed, and states the rules both shells follow now.

## Who renders what

| Surface | Owner | Files |
| --- | --- | --- |
| Desktop wallpaper (always-on shell) | GPUI | `native/shell/helios-gpui-shell/src/views/mod.rs` (`Wallpaper`, static, cached) |
| Top bar, telemetry readout | GPUI | `views/top_bar.rs`, `views/telemetry.rs` |
| Desktop widgets (grid canvas) | GPUI | `views/desktop.rs` (canvas), `views/cards.rs` (widget bodies), `widget_grid.rs` (layout rules) |
| Desktop icons, All apps drawer | GPUI | `views/apps.rs` |
| Quick Access palette | GPUI | `views/palette.rs`, `palette.rs`, `hotkey.rs` |
| Dock and live window previews | GPUI + DWM | `views/dock.rs`, `views/dock_preview.rs` (`DwmRegisterThumbnail`) |
| Menus and tooltips | GPUI | `views/widgets.rs` |
| Hub: Settings, Library, console Home (Play/Games) | WinUI 3 | `src/Helios.Launcher/Dashboard*.cs`, `Dashboard.xaml` |
| Hub desktop home, bar, Control Center, palette, switcher | WinUI 3 | `Dashboard.Desktop.cs`, `Dashboard.Bar.cs`, `Dashboard.ControlCenter.cs`, `CommandPalette`, `SwitcherWindow` |
| Ambient backdrop, particles, aurora, tile focus, window frames | WinUI Composition (custom engine) | `src/Helios.Launcher/Graphics/*` |

The GPUI shell is the always-on desktop. The WinUI hub runs only while it is open; the two talk over
`\\.\pipe\helios-shell-ipc-<SID>` (`helios-ipc::shell`, protocol version 1, unchanged by this work) and share
`theme.json`.

## Where the tokens diverged (before)

- **Accent:** the hub used `#2563EB` (`ConsoleTheme.DefaultAccent`, App.xaml) while the shell and theme.json used
  `#3B82F6`. The hub wrote its accent into theme.json, so the two stayed apart until someone picked an accent.
- **Base:** the hub's darkest surface was `#070C18`, while the shell's wallpaper ran `#03060F` to `#0B1633`, getting
  *lighter* toward the bottom with an accent horizon glow at the foot of the screen.
- **Glass:** the hub's widgets used a radial pool of the accent (`HeliosWidgetFill`, retinted at runtime) and a
  lit-from-above gradient edge. The shell's cards took a per-card hue gradient, a hue rim light and a hue
  catchlight. Neither had a shared hairline token.
- **Radii:** 20 px cards in both shells, but 13–26 px on hub controls and full pills on shell controls.
- **Density:** a 44 px shell bar and 54 px hub islands; an 80 px hero clock; 13.5–19 px body and headline text.
- **Type:** the shell bundled Inter and JetBrains Mono; the hub used the system font everywhere.
- **Artwork tint:** `ArtworkPalette.Aurora` washed the whole screen in the focused art's colors on every Home,
  including the Work desktop.
- **Schema:** `helios-theme.schema.json` listed the token names but no defaults, so nothing checked that the
  schema, the Rust crate and the hub agreed.

## The rules now

**One source of truth.** `sdk/schemas/helios-theme.schema.json` documents every token *with its default*.
`helios-theme`'s tests fail if `Theme::default()` and the schema disagree on any token name or value.
`Helios.Library.BlueSpaceTokens` mirrors the tokens the hub needs, and `BlueSpaceTokensTests` fails if it, App.xaml's
dark brushes, App.xaml's radii or App.xaml's fonts disagree with the schema.

**Three surface layers.**

| Layer | Use | Fill | Edge | Shadow |
| --- | --- | --- | --- | --- |
| 0 | Canvas, wallpaper | `wallpaperTop` → `wallpaperBottom`, one `nebula` falloff from the upper horizon | none | none |
| 1 | Widgets, top bar, dock | `glassBase` (66 %) | 1 px `hairline`, `catchlight` inset | short contact shadow |
| 2 | Popovers, menus, previews, palette, Control Center | `glassElevated` (92 %) | 1 px `hairlineHover` | crisp drop shadow (`shadow`) |

**Accent discipline.** The accent marks state: focus rings, the selected workspace pill, live telemetry, primary
buttons. Idle elements carry no outer glow; hover brightens the hairline and lifts the glass a shade.

**Radii.** 8 px controls, 14 px widgets, 16 px dock and popovers, 1 px borders, in both shells.

**Type.** Inter (Regular, Medium, SemiBold) for chrome at 11–15 px; JetBrains Mono with tabular figures for the clock,
telemetry and shortcut hints. The hub loads the shell's bundled font files.

**Artwork color** lights only Play, the console Home and localized media/game accents. On the Work desktop the aurora
and particles use the Blue Space palette (`BlueSpaceTokens.AmbientColors`).

## Graphics restraint

- **Calm Work desktop.** While the Work desktop shows, `GraphicsEngine` applies `GraphicsProfile.ForWorkDesktop()`:
  no living background (zoom, pan, drifting aurora, light rays, sweeps), neutral saturation, no pointer light or
  parallax on tiles, at most three still aurora pools and at most six particles. Blur, glass and shadows stay; they
  are static and cost nothing per frame.
- **Sparser particles everywhere.** Balanced draws 10 and Ultra 18, fainter and slower than before (rise in 48–150 s,
  shallow twinkle).
- **Occlusion.** The hub already stops every continuous effect when it loses the foreground. The GPUI shell paints
  a static wallpaper and now samples its System widget only while the desktop can be seen: under a maximized or
  full-screen window on its monitor, or while minimized, it reads nothing. `crate::occlusion` and
  `DesktopFeel.Occluded` are the same rule, tested on both sides; the hub's game detection uses it too.
- **Short transitions.** On the Work desktop, `Motion.Transition` holds UI transitions to 120–220 ms after the speed
  preference (`DesktopFeel.TransitionMs`). Spring periods and delays are unaffected.
- **Quiet desktop.** Menu sounds play in Play, the library and whenever a controller drives
  (`DesktopFeel.MenuSounds`); the Work desktop is silent with a mouse and keyboard.

## Desktop widgets

The hero banner and the scrolling card rail are gone. The right-hand side of the desktop is a canvas of square cells
(`widgetCell` 164 px, `cardGap` 12 px) holding live widgets, each its own GPUI entity with its own refresh cadence.

| Widget | Footprints | Interaction in place |
| --- | --- | --- |
| Clock | Small, Medium | Greeting, mono time, localized date |
| Mode | Small | Work, Play and Games pills |
| Controls | Small | Lock, Display off, Sound, Network |
| System | Medium, Large | CPU and memory meters, Task Manager |
| Night | Medium, Large | Sleep left, Display off, Lock |
| Projects | Medium, Large | Pinned folders (scrolls), drop a folder to pin |
| Quick launch | Medium, Large | Dock and desktop pins, All apps |
| Now playing | Medium, Large | Cover art, title and artist, progress, previous / play-pause / next, the player's name (shows its window) |

- **Footprints:** Small 1×1, Medium 2×1, Large 2×2 cells. A widget offers only the sizes it supports.
- **Right-click a widget:** resize, Configure (where there is something to configure), Pin in place / Unpin, Hide,
  Edit widgets. Right-click the canvas to enter Edit widgets or add a hidden widget.
- **Edit widgets:** widgets become labeled outlines over the visible cell grid. Drag one: an accent outline marks a
  free landing spot and a red one a blocked spot. Pinned widgets stay put. Hidden widgets come back from the Add chips.
- **Defaults:** a new desktop shows Clock, Mode, Controls, System, Projects and Now playing. Quick launch and Good
  night start hidden. Existing layouts get Now playing hidden, so an update never rearranges a desktop.
- **Layout rules** live in `widget_grid.rs` (pure and tested): pinned widgets keep their cells first, the rest keep
  theirs when free and otherwise take the first free spot in reading order. A widget never clips: if nothing fits,
  it waits off the canvas. The layout is saved in `shell-state.json` (`widgets`).
- **Hover:** the hairline brightens to `hairlineHover` and the glass lifts a shade. Widgets never scale or tilt.

## Desktop chrome

- **Top bar:** a full-width 32 px rail of Layer 1 glass (hairline along the bottom, catchlight along the top), not
  floating islands. The Helios menu and the workspace pills sit on the left, the clock and date in the center, and the
  telemetry micro-readout, status icons and the Control Center trigger on the right.
- **Control Center:** a Layer 2 popover from the status cluster with toggles, sound and brightness sliders and
  Settings links. It closes on Escape, on a click outside, on Home and when the drawer or Quick Access opens. It is
  fully keyboard driven (Tab, arrows on sliders, Enter/Space) and Escape returns focus to where it came from.
- **Quick Access:** a Layer 2 panel in the upper third (640 px, 48 px rows, a 140 ms fade and lift) over a light
  scrim. The selected row takes the accent fill and outline; kind labels sit at the right, key hints in the footer.
- **Dock:** a floating glass pill with the 16 px radius, running-app dots, restrained magnification and DWM live
  previews. The orb is a flat accent disc with no idle glow.
- **Desktop icons:** hover brightens the hairline and lifts the glass a shade; the accent ring marks selection only.
