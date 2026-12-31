# PixelPerch: the top bar's dynamic island, and the default look

The [Smooth desktop](smooth.md) limits the bundled PixelPerch to a transient top indicator for volume, display brightness and notifications. The dock preview and interactive island described below document the earlier integration.

[PixelPerch](https://github.com/Rover1218/PixelPerch) (MIT, by Rover1218) is a Dynamic-Island-style notch for
Windows 11 written in Rust. Helios ships it as the middle of its top bar, and its look is Helios's default theme.

## What the user sees

- **The bar.** PixelPerch sits in the center. The Helios menu and Work / Play / Games tabs float on the left.
  Tray icons, notifications, system controls and Power float on the right. The controls align with the island's
  height and top offset, leaving its shoulders clear when it hangs from the screen edge.
- **The dock** uses the last PixelPerch look for the floating gap, shape and zoom by default. The explicit
  **Use PixelPerch native dock (Preview)** menu option selects a supervised presentation backend for the compatible
  full-screen Work desktop, with Helios workspace controls and the GPUI fallback retained. See [native integrations](native-integrations.md). The Helios menu can
  override shape and zoom, even with the island off. Helios keeps its own pinned order and groups the existing DWM
  previews by app. Right-click or Shift+F10 lists every window in a group, including minimized windows.
- **Volume and brightness** show in the island; Helios's own pill above the dock keeps power notices and the keyboard
  layout.
- **The Helios menu** has *Hide / Show the dynamic island* (`island` in `shell-state.json`, on by default). Off, or
  when PixelPerch is missing or keeps crashing, the center capsule shows the Helios clock and date. Windowed mode uses the same clock.
- **The default theme** is the `PixelPerch` preset: liquid glass (below).

## Pieces

| Where | What |
| --- | --- |
| `native/vendor/pixelperch` | PixelPerch's source, vendored from upstream commit `1a185647` (v1.3.0). Built with `--features helios`. `HELIOS.md` there lists every change. |
| `native/shell/helios-gpui-shell/src/pixelperch.rs` | Starts and supervises `pixelperch.exe`, reads its look, fits the bar and dock to it. |
| `theme.rs` (`compose`, `bar_theme`) | The dock follows the island palette. Floating controls use desktop colours when the island switches foreground polarity. |
| `views/top_bar.rs`, `views/dock.rs` | The controls around the island; the dock's shape. |
| `native/crates/helios-theme` | The `PixelPerch` preset, the default. |

## The process

- `pixelperch.exe` lives beside `helios-gpui-shell.exe` (`HeliosDesktop\` in the package). `scripts/Build-Native.ps1
  -Desktop` and CI build it and copy it there; the launcher's csproj packs it; `Test-PackageContents.ps1` requires it.
- The shell starts it once its window is up, with `PIXELPERCH_DATA_DIR=<Helios data>\PixelPerch` and
  `HELIOS_SHELL_PID`, inside a job object that ends it with the shell (also after a shell crash: the restarted shell
  starts a new one).
- For a debug desktop, build the vendored PixelPerch with `cargo build --locked --features helios` from
  `native/vendor/pixelperch` and copy `target/debug/pixelperch.exe` beside the debug shell. The Helios
  island uses monitor coordinates for hover, including the gap above a floating clock. The shell only
  realigns its supervised copy when Explorer reserves the menu bar. A standalone copy owns its own hover area.
- **Started is not ready.** The bar keeps its clock until this instance's own window is up and it has written its
  look (`helios-look.json` newer than the start, so an earlier run's file or window does not count). That is looked
  for every 100 ms for at most 10 s after a start, and not otherwise; once ready, its window is checked every 20 s
  (a vanished window is the clock again, and the process is ended and restarted if it does not return in 10 s).
- **Fallback.** A start that sticks or crashes before the island shows is tried three times (waits of 1 and 2 s); a
  crash after it was up is restarted after 1, 2, 4, 8 and 16 s. Then the bar keeps its clock, and the shell's notice
  line says why: hiding and showing the island in the Helios menu tries again. An exit with code 0 after 10 s is the
  user's Quit (PixelPerch's tray menu) and is respected until the island is switched on again.
- **A build that never signals.** The island counts as ready only when it writes its look at start (this build does).
  Another `pixelperch.exe` through `HELIOS_PIXELPERCH` that does not ends in the fallback after about 33 s, with the
  notice; that is intended, since a started process alone says nothing about the island.
- **Off and on at once.** An island switched off is remembered (its job, and whether its supervisor is done) until
  its process is gone, however often the island is switched off and on meanwhile. A start waits for every one of them,
  since one still holds PixelPerch's single-instance name and two islands must never run side by side: up to 5 s,
  then it ends them and waits a moment more; if one still will not end, the bar keeps its clock and the notice says
  so. The waiting is on the supervisor's thread, never the UI thread, and the clock is back as soon as the island is
  switched off.
- **The job.** The process is created inside the shell's job object (`PROC_THREAD_ATTRIBUTE_JOB_LIST` with
  `CreateProcessW`), so there is no moment between its start and the job in which a shell crash could leave it
  running. When Windows refuses that, no process is created: the bar keeps its clock and the notice says so.
- Switching the island off, or quitting the shell, asks PixelPerch to quit as its own Quit and its updater do
  (`WM_APP_QUIT` to its window, so it takes its tray icon away and keeps its files), and the job ends what is left
  after 3 s (400 ms when the shell quits). The bar has its clock back at once. Each start is numbered, so a report
  from the previous run's supervisor (switched off and on quickly) is ignored.
- **Notifications.** To keep only Windows banners, turn off PixelPerch popups. For list-only notifications, go to
  Windows Settings > System > Notifications, select an app and clear Show notification banners. The island respects
  that setting and lists the app's notifications without showing another popup.
- **Helios's keys stay Helios's.** The shell hands the island `HELIOS_RESERVED_KEYS`: Quick Access as configured in
  `shell-state.json` (Alt+Space unless the user chose another), the shell's own shortcuts (Ctrl+Space, Ctrl+Shift+F,
  Ctrl+Alt+O, F11, Shift+F10, Return to Windows), Win, Win+1 through Win+9, Ctrl+Win+1 through Ctrl+Win+9,
  Win+V and Win+Shift+S, the in-window fallbacks and the tiler's chords. The island does not register
  these, whatever its saved `config.toml` says (it is read on every start and every reload, and left as the user wrote
  it); it tells the user once. A PixelPerch installed on its own has no such list and is unchanged.
- The island's events change only how the bar is composed (`views::recompose_theme`): theme.json is read again only
  when it changes on disk.
- `HELIOS_PIXELPERCH=off` stops the shell from starting it; `HELIOS_PIXELPERCH=<path>` uses another build.
- It runs in the Helios package, so it has the package identity its notifications tab needs (Helios declares
  `userNotificationListener`).

### The `helios` feature

It builds on PixelPerch's Store variant (no setup, no updater, no certificate, registry through reg.exe, files outside
its read-only folder) and adds:

- **Files** in `PIXELPERCH_DATA_DIR`. The first start writes a `config.toml` for Helios: a floating island on the
  primary screen, no Run entry, its own dock off. The Helios build ignores saved standalone dock/preview settings.
  Only an explicit supervised `HELIOS_NATIVE_DOCK=1` launch may create a presentation-only dock on the primary
  display; the saved PixelPerch settings stay intact. The dock lens attribution is in the packaged MIT notice.
- **The desktop.** Windows of `HELIOS_SHELL_PID` count as the desktop, so the full-screen Helios window is not taken
  for a game (which would hide the island).
- **Its own single-instance name**, so it runs beside a PixelPerch installed on its own.
- **No Search key by default.** PixelPerch's would take Alt+Space (Helios's Quick Access) or Ctrl+Space (Helios's
  apps drawer) from every app; one can still be chosen in its Settings.
- **No startup task and no restart registration**: Helios starts it.
- **`helios-look.json`** in its data folder, written whole and only when it changes: the island's colours as on screen
  (its theme, the wallpaper's colours for the *wallpaper* theme, the music's tint), its closed size, radius, shape and
  offset, and the dock's shape and gap. Version 1:

```json
{
  "version": 1, "theme": "glass", "glass": true,
  "fill": "#1C1C1EAC", "text": "#FFFFFFFF", "subtext": "#FFFFFF99", "accent": "#2BE4EAFF",
  "island": { "shape": "floating", "width": 200.0, "height": 34.0, "radius": 17.0, "top": 8.0 },
  "dock": { "shape": "island", "gap": 8.0, "zoom": true }
}
```

`fill` is the tint PixelPerch itself uses where it cannot blur, since Helios draws over its own wallpaper and cannot
blur either. A file of another version, or one that does not parse, keeps the last good look.

## Fitting the bar

- `top_bar_height` becomes the island's lower edge (`top + height` floating, `height` hanging), so the controls line up
  with the island and the takeover's work area and every popover anchor follow by themselves.
- The middle of the bar stays free for the closed island: its width, its shoulders when hanging (12 px each side) and
  10 px on each side.
- Only while the island is in the bar: the shell fills the screen and PixelPerch runs. In a window the island stays at
  the top of the monitor, not in Helios's window, so the bar keeps its own clock.
- A Windows contrast theme wins over the island's colours (the bar is tinted before it is adapted).

## PixelPerch, the default theme: Liquid Glass v2

The `PixelPerch` preset defines the desktop's matte plane and the glass above it. GPUI draws tints and gradients.
WinUI reads the palette from the same file and uses native brushes.

| Token | PixelPerch |
| --- | --- |
| Matte | `#1C1D21` at full opacity for widgets and the full-width rail |
| Light / raised glass | `#1C1C1E` at 55 % / 90 %, for the dock and floating controls |
| Catchlight | white at 25 %, tapered along the upper and left edges |
| Hairline / hover | white at 12 % / 24 % |
| Text primary / body / secondary | `#FFFFFF` / `#E5E5EA` / `#A1A1A8` |
| Accent | PixelPerch's cyan `#2BE4EA` (bright `#6FF3F6`) |
| Sky | deep graphite `#15171C` → `#07080A` with a faint cyan falloff, no stars |
| Face | Segoe UI Variable Text (Inter where it is missing); JetBrains Mono for figures |

GPUI cannot blur what is behind a surface, so the glass is clear against what Helios paints under it. Against the Windows
wallpaper (right-click the widget area, **Use the Windows wallpaper**) it reads most like PixelPerch over the desktop.
The sky stays the default background because the crash restart's safe start falls back to it.
Windows Transparency effects off makes the GPUI glass fills solid. A contrast theme uses the Windows system colors.

**Upgrade.** A theme.json that is still an untouched full copy of an older default (Ink, or Blue Space from before
Ink) moves to PixelPerch once at startup (`Theme::adopt_default`). An accent someone picked stays; the old default blue
gives way to the cyan. A file that names a preset on its own, or changed any other token, is left alone.

## Checks

- `scripts/Test-PixelPerchSmoke.ps1` runs the windowed shell with the real `pixelperch.exe` on a development PC and
  checks readiness, a saved key that Helios owns, a restart after a kill, no process left after a shell crash and the
  fallback for an island that never shows (PASS, FAIL or BLOCKED; no keys are sent). It is not the installed-preview
  test.

- CI tests PixelPerch in both variants, builds the Helios one, and audits its lockfile (`cargo deny check advisories
  sources`; its `deny.toml` lets chrono and chrono-tz through: unmaintained, no successor yet).

- `HELIOS_SHELL_ISLAND=preview` draws the bar and dock as if the island ran (its look file, or PixelPerch's default
glass), in a window too, without starting PixelPerch: launch with `--windowed --data-dir <scratch>` and capture
  the shell's own window.
