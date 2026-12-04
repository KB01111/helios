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
