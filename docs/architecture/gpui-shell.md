# The GPUI desktop shell

`native/shell/helios-gpui-shell` is the always-on Helios desktop: the top bar, the desktop icons, the widget canvas and the dock, drawn with [GPUI](https://crates.io/crates/gpui-fast) (`gpui-fast` 0.1.20, Zed's GPU UI framework, DirectX 11 on Windows). The WinUI 3 app (`src/Helios.Launcher`) becomes the hub: it opens on demand for Settings and the game library, and the desktop no longer depends on it running.

## Why a second renderer now

[Decision 1 in the architecture record](README.md#3-decisions) kept WinUI 3 as the only renderer. That still holds for plugins: plugin UI stays declarative and never renders. The desktop itself is the exception, for three reasons.

- **The desktop is on screen all day.** A XAML page that hosts the desktop keeps the .NET runtime, the XAML tree and the compositor resident. GPUI redraws only the entities that call `notify()`, so an idle desktop draws no frames. The telemetry pill shows "idle · 0 redraws".
- **Frame budget.** At 240 Hz a frame has 4.16 ms. GPUI lays out and paints in one Rust pass with no garbage collector, and `AnyView::cached` reuses whole subtrees (the top bar, grid, widget canvas, each widget and the dock) when nothing in them changed.
- **Isolation.** A hub crash, update or restart no longer takes the desktop with it. The shell is one small native process (about 16 MB on disk in release).

What stays in C#: Settings, the game library, Xbox mode integration, the overlay and everything WinRT-heavy. The shell does not reimplement them; it asks the hub.

## Processes

```text
helios-gpui-shell.exe (always on, per user)                    Helios.Launcher.exe (on demand)
  GPUI window: top bar · grid · widgets · dock                  Settings, library, Xbox mode
  pipe server  \\.\pipe\helios-shell-ipc-<SID>  ◄── ShellLink ── Dashboard.ShellHub.cs (connects when running)
  watches theme.json  ◄──────────── shared file ─────────────►  watches and writes the accent
  no hub? opens helios-launcher://settings/<page>  ───────────►  LaunchRequest → Settings page
```

- The launcher MSIX includes the shell. Its opt-in **Helios Desktop** startup task starts it in a window at regular Windows sign-in. The pipe is created with `first_pipe_instance`, so only one copy runs per user.
- When the hub is running, Helios Settings (in the top bar's Helios menu or the Control Center) sends `open_settings` over the pipe. When it is not, the shell activates `helios-launcher://settings[/page]`. The page name may contain only letters, digits and dashes. Windows starts the packaged hub, and its `LaunchRequest` opens that page once the intro has finished.
- Play and Games use `helios-launcher://play` and `helios-launcher://library`. Windows redirects them to the live hub or starts it. Each click requests the destination, including when that mode is already selected.
- Closing the hub sends `hub_closing`. The shell stays up and keeps the desktop.

## Protocol (version 1)

Frames are a little-endian `u32` length and then one UTF-8 JSON object of at most 64 KiB. The object is tagged by `type` in snake case.

- **Rust side:** `native/crates/helios-ipc/src/shell.rs` defines the messages, and its tests pin the exact JSON.
- **C# side:** `src/Helios.Plugin.Client/ShellLink.cs` speaks the same format, and `tests/Helios.Plugin.Tests/ShellLinkTests.cs` drives it against an in-process pipe server.

| `type` | Direction | Fields | Meaning |
| --- | --- | --- | --- |
| `hello` | both, first | `protocol`, `client` | Handshake. The server waits 5 s for it and drops other versions. |
| `mode` | both | `mode`: `work` / `play` / `games` | The current mode selection. |
| `open_settings` | shell → hub | `page`: string or null | Bring the hub forward on Settings (`xbox-mode`, `sound`, …). |
| `theme_changed` | both | | `theme.json` changed. Both sides also watch the file; this covers a missed event. |
| `pin_folder` / `unpin_folder` | shell → hub | `path` | Add or clear a project folder in the workspace catalog. |
| `launch` | hub → shell | `target` | Open a path, URI or `shell:AppsFolder\…` id. |
| `display_off`, `lock` | hub → shell | | Good Night card actions. |
| `running_apps` | shell → hub | `apps[]`: `path`, `title`, `windows`, `focused` | The dock's running apps, for the hub's own switcher. |
| `hub_closing` | hub → shell | | The hub is exiting. |

Both sides skip frames with an unknown `type`, so either side can be updated first.

**Security:**

- The pipe name carries the user's SID.
- The server's DACL (`D:P(A;;GA;;;<SID>)`) admits only that user, and remote clients are rejected.
- The C# client uses `PipeOptions.CurrentUserOnly`, so Windows checks that the server belongs to the same user.

## theme.json

One design-token file in the Helios data folder, read by both processes.

- **Format:** documented for editors by `sdk/schemas/helios-theme.schema.json`. `native/crates/helios-theme` is the authority.
- **Defaults:** every field has one, documented in the schema. The defaults are the Blue Space theme (accent `#3B82F6`, obsidian-navy canvas, two glass layers with an ice-blue hairline, Inter and JetBrains Mono); see [blue-space.md](blue-space.md) for the layer rules and how the schema, the Rust crate and the hub are kept identical.
- **Unknown fields** are rejected.
- **Bad files:** a file that does not parse leaves the current theme on screen. The telemetry pill then says "theme.json not applied". Out-of-range metrics are clamped.
- **Shell:** watches the file and debounces changes by 120 ms. A change re-renders every view once.
- **Hub:** owns only `color.accent`, `color.accentBright` and `color.accentGlow`.
  - Picking an accent in the hub writes the file.
  - An accent edited on disk is adopted by the hub.
  - Writes happen only when the accent actually changes, so the two watchers never echo each other.
  - At startup, if the file still holds the shell's built-in default, the hub's saved accent wins.

Data folder:

1. `--data-dir <folder>`, or `HELIOS_DATA_DIR`.
2. Otherwise, when the shell runs inside the Helios package, the package's `LocalState`.
3. Otherwise, when running a development build of the shell beside an installed hub, its `%LOCALAPPDATA%\Packages\KB01111.HeliosLauncher_<hash>\LocalState`.
4. Otherwise `%LOCALAPPDATA%\HeliosLauncher`, which is the hub's own unpackaged fallback.

The shell keeps its mode, window presentation, telemetry toggle, pinned apps, dock apps, widgets, sleep window, and `quickAccessShortcut` (see Quick Access below) in `shell-state.json`.

The hub owns workspace projects in SQLite. It imports old GPUI folder pins once and writes an atomic `shell-projects.json` projection whenever the workspace list or effective coding app changes. GPUI reads that file even with the hub closed. Folder drops and unpins go back to the hub on the same-user pipe. When needed, the shell opens the hub first and sends the edit after its handshake. It keeps edits in order and replays unconfirmed edits after reconnecting. The hub acknowledges an edit after SQLite commits it and sends rejections back to the desktop.

## Quick Access

GPUI is the way in to what you do every day; only deep settings start the WinUI hub.

- **Palette** (`views/palette.rs`, ranking in `palette.rs`): one field searches open windows, apps, pinned project
  folders and Helios commands (Control Center, Sound, Mute, All apps, Work / Play / Games, Home, Edit widgets, the
  performance readout, Helios mode, Lock, Turn off display, Windows Settings, and Helios settings, which is the one
  command that opens the hub). Once you type it also searches recent files (the newest 40 shortcuts in
  `shell:Recent`, read on a worker each time it opens) and about 60 Windows Settings pages by name and synonym
  (`system_search.rs`: "wallpaper" finds Background, "uninstall" finds Installed apps), opened by their
  `ms-settings:` URI. Before you type it lists open windows (front to back), projects, the dock and desktop pins and
  the commands. Ranking: exact, prefix (shorter names first), word start, initials (`vsc`), substring, then loose
  subsequence; every word of the query has to match; ties go Window, App, Folder, Recent, Helios, Settings. The All
  apps drawer searches with the same rules.
- **Keys:** type to search, Up/Down (also Tab, Ctrl+N/P, Page Up/Down) to move, Enter to run. On a folder Enter opens
  the coding app, Ctrl+Enter File Explorer and Shift+Enter Terminal; on an app Ctrl+Shift+Enter runs it as
  administrator. Escape clears the query, then closes.
- **Shortcut:** `quickAccessShortcut` in `shell-state.json`, in GPUI's form (`alt-space`, the default;
  `ctrl-shift-k`; `win-alt-p`; F-keys alone). It needs Ctrl, Alt or Win so it never swallows typing; an empty string
  turns off the system-wide hotkey and keeps the in-window fallback (`Ctrl+Shift+P`). It is read at start, bound
  inside the window and registered system-wide with `RegisterHotKey` on a thread of its own (`hotkey.rs`,
  `win32::start_hotkey`), so the palette opens from any app with the hub closed. If the configured value does not
  parse, conflicts with an existing shell binding (`Ctrl+Space`, `Ctrl+Shift+F`, `F11`, `Shift+F10`), or is already
  owned by another app, Helios binds a non-conflicting in-window fallback (`Ctrl+Shift+P`, or `Ctrl+Alt+Space` if
  `Ctrl+Shift+P` itself was taken) and says why in the notice line. The Helios menu has a Quick Access item for the
  mouse.
- **Focus round trip:** the shortcut remembers the window that was in front, brings the shell forward and opens the
  palette. Escape (from the palette, from a Control Center opened by it, or on the bare desktop) gives the
  foreground back to that window. Launching, switching, a mouse click in the shell or the shell losing activation
  forgets it; losing activation also closes the palette.
- `HELIOS_SHELL_OPEN=quick-access` opens it at start, for screenshots.

## Rendering and the frame budget

- **One entity per region:** top bar, telemetry readout, Control Center, grid, widget canvas (and one entity per widget: Clock, Mode, Controls, System, Night, Projects, Quick launch) and dock. Each subscribes only to the `StoreEvent`s it shows.
  - The clock and the Good Night card wake on the minute boundary, not on a fast timer.
  - The vitals card samples every 2 s while the desktop can be seen.
- **Fixed-size regions** are wrapped in `AnyView::cached` with an explicit size. A clock tick repaints the Clock widget only; it does not lay out the grid or the canvas.
- **Background threads:**
  - AppsFolder enumeration and icon extraction run on worker threads.
  - Icons are extracted on an STA thread and cached as `RenderImage`s.
  - WinEvent hooks coalesce window changes into one dock rescan per 150 ms while the desktop is visible. A foreground or visibility change resumes scanning after the desktop is uncovered.
  - Dock icons magnify around the pointer with fixed click targets. GPUI requests frames only while they are moving and respects the Windows animation setting.
  - Hover over a running app for a live preview of its first available window. DWM composites one thumbnail into an owned window that leaves keyboard focus alone. Moving away releases the thumbnail. Helios shows the app name when a pinned app is closed and indicates when a running window cannot be previewed.
- **Windows integration (event driven, no polling):**
  - *Now playing* (`media.rs`, `views/media.rs`): one worker thread owns the GSMTC session manager
    (`Windows.Media.Control`) and sleeps until Windows reports a new session, track, playback state or timeline.
    Cover art is decoded there once per track (at most 4 MiB in, 192 px out) with its tint, which washes the card.
    The progress line repaints once a second only while something plays and the desktop can be seen.
  - *Volume OSD* (`quick::watch_audio`, `views/osd.rs`): an `IAudioEndpointVolumeCallback` on the default speaker,
    re-registered by an `IMMNotificationClient` when the default device changes. A pill above the dock answers the
    volume keys when Explorer's taskbar is gone (Xbox mode, Helios mode) and the desktop is visible. Helios's own
    slider writes carry a private event-context GUID, so they never echo in the OSD. The open Control Center follows
    the same notifications live.
  - *Power OSD* (`power.rs`, `views/osd.rs`): the shell window's subclass forwards `WM_POWERBROADCAST` /
    `PBT_APMPOWERSTATUSCHANGE`, and the same pill says *Charging* or *On battery* when the charger is plugged in or out,
    and *Battery low* (20 %) or *Plug in soon* (10 %) once on the way down; unplugging a battery already at or below a
    level gives that warning instead of *On battery*. The top bar's battery readout, and an open Control Center's,
    update at the same moment instead of on the next refresh. Warnings show even over the Control Center; nothing shows while
    Explorer's taskbar is up.
  - *Wallpaper* (`wallpaper.rs`): right-click the widget canvas for **Use the Windows wallpaper**. The shell decodes
    `%APPDATA%\Microsoft\Windows\Themes\TranscodedWallpaper` (falling back to `SPI_GETDESKWALLPAPER`) on a worker,
    scaled to cover the primary display and capped at 3840 px. A veil scaled by the picture's mean brightness and
    deeper bands under the menu bar and the dock keep text readable. The folder is watched, so a new wallpaper or a
    slideshow step appears without a restart. Stored as `wallpaper` (`blueSpace` / `windows`) in `shell-state.json`.
  - The dock's quick settings button opens the Helios Control Center (which drops in with a 180 ms fade and slide),
    not Explorer's, which does not exist in Xbox mode.
- **Window:**
  - As the desktop it is fullscreen, frameless, `WS_EX_TOOLWINDOW` (not in Alt+Tab or the taskbar), with no DWM border and square corners.
  - F11 or the **Desktop view** tile toggles a windowed view: 1600×960, rounded corners, in the taskbar.
  - An inactive window refreshes at most every 33 ms.
  - As the desktop it stays behind every app window (`zorder.rs`): a window subclass rewrites each z-order change to
    `HWND_BOTTOM`, so clicking an icon or a widget never raises the full-screen shell over open apps. Quick Access
    from another app and a hub "show" raise it on purpose; it settles to the bottom again when it loses activation.
  - Lock, Fast User Switching and Remote Desktop disconnects (`WM_WTSSESSION_CHANGE`, `session.rs`) count as
    occluded, so sampling stops while nobody can see the session.
- **Windows key** (`winkey.rs`): a tap of Win on its own opens Quick Access instead of Start, by default only while
  Explorer's taskbar is hidden. `winKey` in `shell-state.json` is `whenTaskbarHidden` (the default), `always` or
  `windows` (never touch the key). Every Win+ chord reaches Windows. A low-level hook on its own thread recognizes the
  tap; it swallows only that Win release and replays it after a masking key, so Start stays closed.
- **Failure** (`crash.rs`): every panic is appended to `shell-crash.log` with a backtrace. A panic on the UI thread
  aborts so Windows Error Reporting restarts the shell (`RegisterApplicationRestart`, after at least 60 s of run
  time), and the restarted shell says so in its notice line. A `shell-state.json` that cannot be read is kept as
  `shell-state.json.corrupt-<seconds>` instead of being overwritten by the defaults.
- **Measuring:**
  - Ctrl+Shift+F shows the telemetry pill: fps, slowest frame and display rate from GPUI's own draw histograms. It leaves out its own repaints.
  - Set `HELIOS_SHELL_FRAME_LOG=1` to also print per-250 ms frame percentiles to stderr.
  - `scripts/Measure-ShellIdle.ps1 -Shell <release exe>` turns that log into budgets, and CI runs it on every pull
    request. It measures time to the first window, then a quiet visible stretch (live widgets tick about once a
    second: at most 3 fps and 0.5 % of the machine) and a stretch minimized without focus (no frames beyond the one
    for the minimize itself, and at most 0.2 % of the machine, the release target). CI allows 3 % for the visible
    stretch, since its runner draws in software (WARP) on 4 cores; the other budgets are the same. It writes a JSON
    report (CI uploads it as `shell-budgets` and shows it in the job summary) and exits 1 over budget or when the
    numbers cannot be trusted (the shell exited or showed no window, logged no frames or did not minimize, another
    shell was running, or the pointer moved over the window). `-Evaluate <report.json>` judges a saved report against the budgets its run
    recorded (one passed on the command line wins) and fails a report missing a measured value;
    `tests/Measure-ShellIdle.Tests.ps1` uses it to check the verdict.
  - `HELIOS_SHELL_TIME=HH:MM` pins the clock for repeatable screenshots.
  - `HELIOS_SHELL_OPEN=control-center` opens the Control Center at start, for screenshots.

## Taskbar guard

`helios-guard.exe` (`native/shell/helios-guard`, shipped beside the shell in `HeliosDesktop\`) owns hiding Explorer's
taskbars while Helios replaces them. The process that takes over starts
`helios-guard --owner <pid> --record <data>\taskbar-guard.json [--reserve <top>,<bottom>] --release <event>` and
signals that event to end it. Each guard gets its own event (`Local\HeliosTaskbarGuard.Release.<pid>.<n>`), kept open
until that guard exits, so a guard still restoring for an earlier session never loses its signal and a new guard never
sees it. Two processes take over today:

- the hub, in Helios mode without Xbox mode, with no reserve (the hub covers the screen);
- this shell, while it is the full-screen desktop and *Replace the Windows taskbar* is on (`replaceTaskbar`, off by
  default, toggled from Quick Access). The shell reserves its bar and dock in physical pixels (`takeover.rs`): the
  space it keeps clear for its own content (the bar and the margin under it; the dock, its margin and
  `dockClearance`), plus an 8 px gap. It restarts the guard when the display scale or the theme's bar and dock sizes
  change, and releases it when it becomes a window.

A new guard waits up to 3 s for one that is still finishing, then exits as busy. Both owners notice: the hub starts
another (a few times) and then falls back to hiding in-process; the shell looks again after 4 s and retries likewise.

Work areas are never written directly: Explorer recomputes them from the registered app bars and undoes a direct
`SPI_SETWORKAREA` within a second. The guard works with that machinery instead. It:

- switches Explorer's taskbar to auto-hide (`ABM_SETSTATE`), so the taskbar reserves nothing, writing the original
  state to the record first. Until the record is on disk it changes nothing and tries again every 2 s;
- hides `Shell_TrayWnd` and every `Shell_SecondaryTrayWnd` with `ShowWindowAsync`, because Explorer can be busy for a
  second after the state change and the guard must stay free to notice its owner ending;
- registers a hidden app bar per reserved edge of the primary monitor (`ABM_NEW`, `ABM_QUERYPOS`, `ABM_SETPOS`), so
  Windows itself keeps maximized windows between the Helios bar and the dock. It settles them again on
  `ABN_POSCHANGED` and after display changes, and retries an edge Windows refused to register;
- is per-monitor DPI aware, so the rectangles it registers are physical pixels;
- re-hides a taskbar that Explorer shows again:
  - after an Explorer restart (`TaskbarCreated`), when it also registers its app bars again, since Explorer forgets
    them;
  - after a display change;
  - whenever Explorer shows a tray window (an out-of-context `EVENT_OBJECT_SHOW` hook on Explorer only);
- restores everything as soon as the owner's process handle is signaled: it removes the app bars, shows the taskbars
  and puts back the original auto-hide state. A fail-fast, a hang killed from Task Manager or a crash never leaves
  the PC without a taskbar;
- runs once per session (`Local\HeliosTaskbarGuard`) and logs to `taskbar-guard.log`.

If the guard itself is killed, the next guard adopts the record it finds, and the hub puts the recorded taskbar state
back (`ExplorerTaskbar.RecoverAbandoned`) when it next leaves Helios mode, starts, or sees its guard end unasked. A
record that cannot be read at that moment is kept for the next try; a damaged one is removed once the taskbars are
shown. Development builds without the guard keep the hub's in-process
path, which also switches to auto-hide and back.

### Secondary displays

The full-screen desktop opens one more window per non-primary display (`displays.rs`). The window shows only the
wallpaper, is never activated, and is pinned to the bottom of the z-order. It follows `observe_displays`: a display
that appears gets a window, and one that is removed or changes bounds loses it. The bar and the dock stay on the
primary display.

## Accessibility

gpui-fast builds an AccessKit tree whenever a UI Automation client (Narrator, Inspect, a test) asks for one, and
hands it to Windows through `accesskit_windows`; nothing is built while no client is attached. An element is in the
tree only if it has an id and a role, so every interactive surface sets both and a label:

- the bar is a toolbar of buttons (Helios, clock, Control Center with its battery state, Power), with the modes as a
  tab list and the notice line as a status;
- the dock is a toolbar of buttons, one per app, with a description of what is running ("Running, 2 windows");
- Quick Access is a combo box whose value is the query, with the results as a list box. Typing stays on the field,
  and the highlighted result claims the accessibility focus (`aria_active_descendant`), so Narrator reads each
  result as you move. All apps is a dialog holding the same kind of combo box ("Search apps") around its grid, and
  context menus work the same way, each named for what it acts on ("Firefox options", "Power");
- the Control Center is a dialog: tiles are buttons (Bluetooth and Mute are switches with their state), sliders
  report value, range and step and accept Increment, Decrement and SetValue, and the Settings shortcuts are links;
- cards and widgets label their buttons and list items.

Keyboard: Tab and Shift+Tab move through the bar's buttons, the mode tabs, the dock's orb, All apps and app slots, and
every icon button; Enter or Space presses the focused one. In a tab list (the bar's modes, the Mode widget) only the
selected tab is a Tab stop, and the arrow keys, Home and End select and focus the others.

An accessible Click is delivered as a real click at the element's center, so every click and mouse-down handler
works from Narrator, voice access and UIA tests unchanged. gpui-fast 0.1.20 has no disabled, modal or controls
property: an unavailable menu item or media button says "Unavailable" in its description and ignores clicks, the
desktop under an open overlay stays in the tree, and the dock orb and the Control Center button report
`expanded` without naming what they open. To list the tree, start the shell and walk it with
`System.Windows.Automation` (no input is sent).

## Look

- **Brand mark:** the Helios mark (`assets/icons/helios.svg`, original artwork) is an H whose crossbar is the sun, with the stems curving around it. It sits at the start of the top bar and in the dock's orb. Every other icon is Lucide, at a 1.75 px stroke.
- **Cards** each carry a hue: Projects the accent, Good Night the sleep indigo, System the cyan of good health.
  - The hue tints the glass from the top-left corner, lights the rim along the top edge and fills the icon well in the header.
  - Titles are in sentence case.
- **Pills** come in three kinds:
  - *Action chips* are quiet ghost capsules that take the accent only on hover.
  - *Readouts* show a muted label and a mono value on a tinted inset (`Wake │ 07:00`).
  - The *active segment* (the current mode or an open drawer) is solid lit glass with a small glowing bar at its foot.
- **Gauges** are segmented, and the top fifth lights amber.
- **Fonts:** Inter and JetBrains Mono are bundled (OFL), so nothing falls back to Segoe UI.

## Layout rules

- **Margins:** 24 px at the sides and 20 px at the top.
- **Top bar:** one 32 px Layer 1 glass rail across the full width. Left: the Helios menu and the Work / Play / Games pills (the indicator slides in 180 ms). Center: the clock and date in mono figures. Right: the performance readout when shown, the status cluster (network, sound, battery) that opens the Control Center, and Power.
- **Control Center** (`views/control_center.rs`, system side in `quick.rs`): Wi-Fi, a Bluetooth toggle (WinRT `Windows.Devices.Radios`), the Helios window mode and G-Helper on ASUS laptops (found running, from a Start menu shortcut or in the usual folders; opened from its own folder so a tray copy shows its window). Sound (Core Audio endpoint volume and mute) and brightness (WMI, built-in panels only) sliders, and links into Windows Settings. Values are read on worker threads each time it opens. Every tile, slider and link is a focus stop: Tab and Shift+Tab cycle inside the panel, arrows move between controls and change a focused slider by one 5 % segment (Page Up/Down four, Home/End off/full), Enter or Space presses a tile, and Escape closes it and returns focus to where it was (or to the app Quick Access was summoned from). Opened from the dock it focuses the first tile; from Quick Access's Sound command, the volume slider.
- **Dock:** a floating Layer 1 glass pill with the popover radius (16 px), running dots under open apps (the focused one in the accent), and restrained magnification (at most 1.25× with a 4 px lift).
- **Body:** the desktop icons on the left; the widget canvas on the right, as many whole 164 px cells (12 px gaps) as fit about a third of the width and the height above the dock.
- **Dock clearance:** everything above the dock reserves `dockHeight + dockBottomMargin + dockClearance` (60 + 24 + 28 px), so no card or tile is ever drawn behind it. The grid scrolls inside that space; widgets that do not fit wait off the canvas (Edit mode names them) until there is room.
- **Scaling:** all sizes are logical pixels, which GPUI scales by the monitor's DPI.
