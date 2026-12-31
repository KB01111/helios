# The GPUI desktop shell

The full-screen Work desktop now uses [Smooth](smooth.md) for its bar, panels and switcher. The GPUI bar and dock below remain available in classic mode, windowed previews and layout editing.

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

- The launcher MSIX includes the shell. Its opt-in **Helios Desktop** startup task opens a window by default. At Windows sign-in it requests takeover only if full-screen taskbar replacement was explicitly saved, fewer than three consecutive starts failed and no recovery marker is present. The pipe is created with `first_pipe_instance`, so only one copy runs per user.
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
- **Defaults:** every field has one, documented in the schema. The defaults come from the preset the file's `name` picks: PixelPerch (the default: see-through liquid glass with a bright specular rim, white type, PixelPerch's cyan accent `#2BE4EA`, Segoe UI Variable; see [pixelperch.md](pixelperch.md)), Ink (matte near-black surfaces, warm bone type and hairlines, accent `#3B82F6` for state, no stars) or Blue Space (obsidian-navy glass with an ice-blue hairline and a starfield). Ink and Blue Space use Inter; all use JetBrains Mono and the same metrics. `{ "name": "Blue Space" }` is the whole Blue Space theme; tokens in the file override the preset. See [blue-space.md](blue-space.md) for the layer rules and how the schema, the Rust crate and the hub are kept identical.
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

## Stage Editor

Right-click the desktop and choose **Edit Desktop**, or press **Ctrl+Shift+E** while the shell has focus.
Choose a bar (Orpheus, Islands, Sumi or Kairos) and a dock (Islands, Flush or Engawa). Each can use any
edge. When both occupy the same edge, the bar sits outside the dock. The editor previews each change. **Save** or **Ctrl+S** commits the
layout. **Cancel** or **Escape** restores the starting layout and leaves other preferences intact.
**Reset all displays** previews the default bar, dock and widget grid until you save. Drag an unlocked widget to see the snap guides and drop outline.

The display button cycles through connected monitors. **Shared** edits the common layout. Click it to
copy the current layout into a **This display** override before customizing a monitor. Clicking **This
display** again discards the override and rejoins Shared. The widget canvas and its margin controls
belong to the display hosting the main shell. Each override includes a widget layout for when that
display hosts the shell. GPUI derives the display key from the Windows device name, so reassigning
display outputs can change which override is used.

For a windowed check, set `HELIOS_SHELL_OPEN=stage-editor` and launch with `--windowed --data-dir <scratch>`.
Deploy the matching guard alongside the shell for four-edge work-area reservations.

## Quick Access

GPUI is the way in to what you do every day; only deep settings start the WinUI hub.

- **Palette** (`views/palette.rs`, ranking in `palette.rs`): one field searches open windows, apps, pinned project
  folders and Helios commands (Control Center, Sound, Mute, All apps, Work / Play / Games, Home, Edit Desktop, the
  performance readout, Helios mode, Lock, Turn off display, Windows Settings, and Helios settings, which is the one
  command that opens the hub). Once you type it also searches recent files (the newest 40 shortcuts in
  `shell:Recent`, read on a worker each time it opens) and about 60 Windows Settings pages by name and synonym
  (`system_search.rs`: "wallpaper" finds Background, "uninstall" finds Installed apps), opened by their
  `ms-settings:` URI. Before you type it lists open windows (front to back), projects, the dock and desktop pins and
  the commands. Ranking: exact, prefix (shorter names first), word start, initials (`vsc`), substring, then loose
  subsequence; every word of the query has to match; ties go Window, App, Folder, Recent, Helios, Settings. The All
  apps drawer searches with the same rules.
- **More than names:** arithmetic answers in place (`calc.rs`: `12*7`, `sqrt(16)`, `2^10`; Enter copies the result).
  A query that looks like a path (`C:\`, `~\Doc`, `%APPDATA%\`) lists that folder's entries (`file_search.rs`;
  dotfiles only when the filter starts with `.`), and Tab completes. Files from the Windows Search index
  (`SystemIndex`) come last. Quick Access requests up to eight indexed files and reserves up to three result
  slots for them; more can appear when other results leave room. Plugin commands come from
  Helios Core when the palette opens ("Plugin · id"); running one shows the plugin's reply as a notice.
- **Keys:** type to search, Up/Down (also Tab, Ctrl+N/P, Page Up/Down) to move, Enter to run. On a folder Enter opens
  the coding app, Ctrl+Enter File Explorer and Shift+Enter Terminal; on an app Ctrl+Shift+Enter runs it as
  administrator. With a query, **Esc Clear** removes the text and keeps Quick Access open. With the field empty,
  **Esc Close** dismisses Quick Access. If you used the keyboard shortcut, focus returns to the previously active app.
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
- `HELIOS_SHELL_OPEN=quick-access` opens it at start, for screenshots; `HELIOS_SHELL_OPEN=code-workspace` opens it on
  Configure Code workspace.

## Workspaces and plugins

- **Workspaces as desktops.** The hub writes its workspaces into `shell-projects.json` next to the projects
  (`ShellProjectFile.Write`): each item's kind, title, `target` (what the shell matches against its own apps) and
  `launch` (what it opens: the Start entry, `steam://rungameid/N`, `shell:AppsFolder\<AUMID>`, a folder or a URL).
  Command items stay in the hub, but their plugins are listed in `plugins`. The dock shows fixed workspace targets next to the orb.
  When the hub has no workspace definitions, the base desktop is Work and the other choices are Research and Gaming.
  The shell saves the selection as `workspace`. The desktop starts without app tiles or Places.
  All apps lists workspace entries and pins first, followed by the remaining catalog. Users can opt into Work shortcuts.
- **Surface ownership.** GPUI owns the desktop, dock, app drawer, command palette, workspace switching and tray.
  The supervised PixelPerch island owns the clock, media and live status while active. Stock Work shows Projects
  and slim System. Play shows Jump back in. Explicit widget layouts remain editable. The WinUI Hub owns configuration,
  onboarding and the project catalog.
- **Depth and idle.** The background (L0) supplies one downscaled Gaussian blur per wallpaper, computed off the UI
  thread and reused behind the drawer and palette. L1 widgets use 34% fill, L2 chrome 65% with a catchlight, and
  L3 overlays 91% over a dimmed background. Accessibility settings may increase opacity. Springs and deceleration
  stop requesting frames at rest. Changes to visible data can still cause redraws.
- **Window ownership.** In desktop mode the tiler waits for a guard before parking eligible windows beyond the virtual
  screen. With Explorer visible it starts a window-only guard on demand. The guard pins the shell process
  handle and never hides the taskbar. Both processes use physical pixels. The parking journal lives on each HWND and includes its owner shell PID and original coordinates.
  Closing a window destroys its journal. The guard checks surviving windows on recovery and retries incomplete
  moves before clearing the recovery record. Each workspace keeps its own in-memory tiling tree when tiling is on.
  When another app covers the dock, moving into the bottom 2 physical pixels of the primary screen reveals a temporary dock.
  The transparent gap below the icons keeps the dock open as the pointer crosses it.
- **Switching workspaces** (`glide.rs`, `views/dock.rs`, `views/apps.rs`). The tiles and the dock's label change at
  once; focus and content never wait for motion. The selected desktop's capsule glides to its new dot and the grid
  slides 20 px in the direction of travel with a 205 ms critical spring. The optional precision touchpad
  listener hands horizontal displacement and release velocity to the grid. The dock uses a 160 ms spring.
  A second switch redirects the current motion so quick switches back and forth never
  queue. With Animation effects off the state changes in place. The dots keep fixed 24 px targets and the label a
  fixed width, so hovering or focusing a dot (which names it there) never moves the dock. The selected desktop is a
  wider capsule with its name in semibold, readable without color. In the row, only the selected dot is a Tab stop;
  the arrow keys, Home and End switch desktops.
- **An empty desktop or workspace** says so in one line and offers **Open an app** (All apps) and **Open Code
  workspace**, as small chips where the tiles would be.
- **Plugin widgets** (`plugins.rs`, `views/plugin_surface.rs`). The shell is a Helios Core client
  (`helios-desktop`, the per-user pipe, a 4 s timeout per call). It draws the declarative node trees plugins return
  on three surfaces: `dynamic_bar` pills in the top bar before the tray; the `island`, which a click on a pill opens
  under it (the plugin's live activity, larger and with its controls, closing on Escape, a click outside or when the
  activity ends); and `workspace` cards above the desktop tiles, only for the plugins the active workspace lists. Buttons run the node's action and the widget is asked again.
  Core is asked no more often than `refresh_after_ms` (at least a second apart), every 5 s for a shown widget that
  asks for nothing (a paused timer), or every 20 s while nothing shows; with the hub closed that costs one failed
  pipe open. Core serves one client per pipe instance, so a client that finds it busy waits up to a second.

## Control Center tiles that change Windows

Besides Wi-Fi, Bluetooth, sound and brightness, two tiles change system state:

- **HDR** (`hdr.rs`): DisplayConfig advanced colour info (type 15) and set-HDR-state (type 16), the same calls as the
  hub's `HdrDisplay`. It turns HDR on or off on every capable display and reads back after 400 ms.
- **Power mode** (`power_mode.rs`): the powrprof overlay scheme (Best power efficiency, Balanced, Best
  performance), resolved at run time like the hub does, cycled Balanced → Performance → Efficiency. The tile hides
  where the overlay call is missing.
- **Focus** is shown, not set: `FocusSessionManager` start and stop are a Limited Access Feature, so the bell mirrors
  Focus and links to its settings.

## Touch, edge swipes and the controller

- **Touch keyboard** (`touch.rs`): opening Quick Access or All apps shows the touch keyboard through TabTip's
  `ITipInvocation` (starting `TabTip.exe` when needed, polling `IFrameworkInputPane` until it shows) when the last
  input was touch or pen (`GetCurrentInputMessageSource`) or the PC is in tablet posture; closing hides it.
- **Edge swipes** (`edge.rs`): in full screen, a touch that starts within 24 px of an edge and travels 72 px inward
  (more than 1.5 times sideways) opens Quick Access (left), the Control Center (right) or notifications (top). The
  shell window turns off Windows' own edge gestures (`PKEY_EdgeGesture_DisableTouchWhenFullscreen`) only while it is
  the full-screen desktop.
- **Controller** (`controller.rs`): XInput, polled every 16 ms while the shell is in front, 500 ms behind and
  1.5 s while no pad is connected. The D-pad and left stick move focus (repeat after 380 ms, then every 90 ms), A
  is Enter, B is Escape, X the context menu (Shift+F10), the bumpers Shift+Tab and Tab, Start opens Quick Access
  and Back the Control Center (XInput does not report the Guide button). Input waits for a neutral pad
  after the shell comes to the front.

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
  - Hover over a running app or click a grouped icon to choose a window. The pointer can cross the gap
    between the dock and the cards. Click any card to restore and focus that window, including minimized
    windows. Minimized windows use the last frame available from DWM. The overflow button and keyboard activation open the full window menu.
    The X on a preview requests a normal close for that window. Right-click a running icon and choose
    **Close application** to request a close for each window in that dock group. Apps handle their own save prompts.
    Single-window icons still switch directly. Moving away releases the DWM thumbnails.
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
    slideshow step appears without a restart. Stored as `wallpaper` (`blueSpace` / `aurora` / `space` / `windows`)
    in `shell-state.json`.
  - *Live wallpapers* (`views/live.rs`, `aurora.rs`, `space.rs`): **Aurora** (light ribbons, the default for new
    profiles) and **Deep space** (a starfield with a galactic band, HDR-style overexposed star cores that burn to
    white, bloom and diffraction spikes, plus an occasional shooting star). Both are OLED-first: everything below one
    code value is exactly black. Two layers are generated once on a worker at the display's physical resolution plus
    5% parallax overscan (capped at 4096 px / 4096×2304 px of area), so texels map 1:1 to pixels; a DPI or display
    change regenerates them. The layers follow the pointer at different depths and settle when it stops; frames run
    only while something moves. Shooting stars (16–50 s apart, about 1 s each) and parallax stay off when Windows
    animations are disabled. Contrast themes fall back to the static sky. The renderer's swapchain is 8-bit SDR, so
    stars peak at SDR white, not true HDR nits.
  - *Brightness OSD* (`power.rs`, `views/osd.rs`): `RegisterPowerSettingNotification` for
    `GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS` delivers each change of the built-in display's brightness as
    `PBT_POWERSETTINGCHANGE`; the pill shows the level under the same conditions as the volume pill (the first report
    is a baseline, not a change). An open Control Center's slider uses the same value instead of a WMI read.
  - *Tray icons* (`tray.rs`, `views/tray.rs`): while Explorer's taskbar is hidden, the apps' notification-area icons
    sit in the Helios bar. A topmost, invisible `Shell_TrayWnd` (marked with the `HeliosTrayHost` window property so
    the guard, the hub and Helios itself skip it) receives `Shell_NotifyIcon`'s `WM_COPYDATA`, forwards every message
    to Explorer's tray with Explorer's answer returned to the app, and broadcasts `TaskbarCreated` so running apps
    add their icons again. Clicks follow each icon's protocol version (`NIN_SELECT`, `WM_CONTEXTMENU`, the anchor
    point). The icons Windows is set to show on the taskbar (`HKCU\Control Panel\NotifyIconSettings`, `IsPromoted`)
    sit in the bar (at most 8); the rest wait behind a chevron, with a link to the taskbar settings. It engages one
    second after the taskbar hides and lets go 75 s after it comes back. `trayIcons` in `shell-state.json` is
    `whenTaskbarHidden` (the default) or `off`; Quick Access has **Show tray icons in the bar** / **Leave tray icons
    to Windows**. `HELIOS_SHELL_TRAY=always` engages it with the taskbar visible and logs each snapshot, for checks.
  - *Notification center* (`notifications.rs`, `views/notifications.rs`): a bell in the bar, with a count, lists the
    toasts Windows is holding (`UserNotificationListener`), newest first. Clicking one opens its app
    (`shell:AppsFolder\<AUMID>`), the cross or Delete dismisses it, **Clear all** empties the history. Windows still
    draws the toasts. The bell refreshes on Windows' `NotificationChanged` event, or every minute when that is not
    available. Without consent the center asks for it (then Settings > Privacy > Notifications); a build without the
    package's `userNotificationListener` capability links to Windows' own notification center. The bar's bell and
    Quick Access's **Notifications** open it. `HELIOS_SHELL_OPEN=notifications` opens it at start.
  - *Control Center*: Wi-Fi (the connected network, nearby networks through Native Wifi with a saved profile joined in
    place and others handed to Windows' list, and the radio switch), Bluetooth, the microphone (mute on both the
    console and the communications capture device), tiling, the speaker volume with the output device chooser
    (`IPolicyConfig::SetDefaultEndpoint` for every role) and the brightness slider. Since Windows 11 24H2 the
    network list needs location access for desktop apps; without it the panel says so and still shows the connected
    network. `HELIOS_SHELL_OPEN=wifi` opens it with the Wi-Fi panel showing.
  - The bar's status cluster opens the Helios Control Center (which drops in with a 150 ms fade and slide), not
    Explorer's, which does not exist in Xbox mode.
- **Window:**
  - As the desktop it is fullscreen, frameless, `WS_EX_TOOLWINDOW` (not in Alt+Tab or the taskbar), with no DWM border and square corners.
  - F11 or the **Desktop view** tile toggles a windowed view: 1600×960, rounded corners, in the taskbar.
  - An inactive window refreshes at most every 33 ms.
  - As the desktop it stays behind every app window (`zorder.rs`): a window subclass rewrites each z-order change to
    `HWND_BOTTOM`, so clicking an icon or a widget never raises the full-screen shell over open apps. Quick Access
    from another app and a hub "show" raise it on purpose; it settles to the bottom again when it loses activation.
  - Lock, Fast User Switching and Remote Desktop disconnects (`WM_WTSSESSION_CHANGE`, `session.rs`) count as
    occluded, so sampling stops while nobody can see the session.
- **Windows key** (`winkey.rs`). A tap opens All apps in desktop mode, as do the orb and Ctrl+Space. Alt+Space remains Quick Access. The `winKey` setting accepts
  `desktop` (default), `whenTaskbarHidden`, `always` or `windows`. The last option leaves all Win chords to Windows.
  Win+1 through Win+9 select dock apps, followed by named workspaces. Ctrl+Win+1 selects the base desktop
  and Ctrl+Win+2 through Ctrl+Win+9 select the first eight named workspaces.
  Win+V and Win+Shift+S call the supervised island's clipboard and capture actions. The island advertises
  available actions through `Helios.Island.Actions.v1` on its overlay window. The shell checks the child PID
  and capability bits before posting message `0x8048` with action 1 or 2. Unsupported actions stay with Windows.
- **Workspace overview** (`views/overview.rs`). Ctrl+Alt+O opens the grid. For three-finger swipe up,
  assign Ctrl+Alt+O as the custom shortcut in Windows touchpad advanced gestures. Alternatively, on Precision
  Touchpads that report three simultaneous contacts, set swipe up to Nothing in Windows, set
  `"overviewSwipe": true` in `shell-state.json` and restart Helios. This opt-in listener waits for raw HID
  messages and leaves system mappings intact. Use only one method to avoid triggering both actions.
  Click a card to focus it, drag between eligible windows to swap, or drop on a workspace in desktop mode
  to move the window. Minimized windows use DWM previews when available. Protected windows retain title cards. Type to filter, press Tab for the full
  Quick Access list, or enter a calculation. `/agent` searches commands published by enabled Core plugins.
  Enter invokes the selected command. No text is sent to an external model by the overview.
- **Failure** (`crash.rs`): each panic appends one JSON record to `shell-crash.log` with UTC epoch seconds, build,
  UI or worker thread, source basename and line number. The file omits panic payloads, user paths and backtraces. A panic on the UI thread
  aborts so Windows Error Reporting restarts the shell (`RegisterApplicationRestart`, after at least 60 s of run
  time), and the restarted shell says so in its notice line. A `shell-state.json` that cannot be read is kept as
  `shell-state.json.corrupt-<seconds>` instead of being overwritten by the defaults.
- **Measuring:**
  - Ctrl+Shift+F shows the telemetry pill: fps, slowest frame and display rate from GPUI's own draw histograms. It leaves out its own repaints.
  - Set `HELIOS_SHELL_FRAME_LOG=1` to log draw percentiles to stderr even with the readout hidden.
    The idle harness uses this path so the counter does not generate its own repaints.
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
taskbar while Helios replaces it. It is the only thing that changes the taskbar: the hub has no in-process fallback in
a packaged build. The process that takes over starts

`helios-guard --owner <pid> --kind desktop|hub --record <data>\taskbar-guard.json [--reserve <top>,<bottom>] --release <event> --ack <event> [--peek <event>]`

and signals the release event to end it. Each guard gets its own events (`Local\HeliosTaskbarGuard.{Release,Ack,Peek}.<pid>.<n>`).

### One owner, bounded phases

A session has one takeover owner. The record names its kind (`desktop` or `hub`), and a guard for the other kind exits
6 (*other owner*) without touching anything while that owner and its guard live, so Helios Desktop and Gaming/Home are
mutually exclusive. The phases are journaled in the record (v2, `plan.rs`) before each one starts:

| Phase | Entered when | Leaves to |
| --- | --- | --- |
| inactive | no record | preparing (start) |
| preparing | the original state is on disk, before any change | active (verified), restoring (failure, release or a 5 s deadline) |
| active | the guard has checked from outside that the primary taskbar is hidden, auto-hide is on, the app bars are registered and the work area sits inside the monitor clear of the reserve | restoring |
| restoring | release, owner gone, failure or user change | inactive (verified restore: record deleted), or stays restoring with the record kept |

Helios Desktop reports *Preparing* while it waits up to 16 s for the guard to confirm the *active* check
(`ACK_TIMEOUT` in `takeover.rs`). This wait includes guard startup and the guard's own 5 s preparation deadline.
Confirmation timeouts, setup failures and verification failures count toward the three consecutive failed
starts allowed by `FailureBudget` in `takeover.rs`. A successful confirmation resets the count.

- **Busy (exit 3)** means the guard could not acquire the session mutex. This counts as a failed start.
- **Other owner (exit 6)** means the journal identifies a live takeover by the hub. Desktop waits before
  trying again without counting a failure.
- **Explorer unavailable (exit 7)** means the guard could not find Explorer's taskbar. Desktop waits and
  retries without counting a failure.

After the third failed start, Desktop turns off **Replace the Windows taskbar**. The running shell stays
full-screen. Press **Ctrl+Alt+Shift+W** to return it to a window. If the taskbar is still hidden, run
**Helios Recovery** from Start. The next Desktop sign-in launch opens in a window while replacement is off
or the failure count is still at the limit (`sign_in_windowed` in `state.rs`).

The WinUI hub handles guard exits separately (`TaskbarTakeover.OnGuardExit`). It retries a busy guard up to
three times. A setup failure or exhausted retries trigger an attempt to restore Explorer's taskbar. The hub
stays in Helios Gaming Mode. Running Helios Recovery also tells the hub to leave that mode.

The guard journals the original auto-hide state, then the state it is about to apply, before changing anything. On
restore it writes the original back only if the taskbar is still in the state it applied: a user who changed the
taskbar setting meanwhile keeps their choice, and a guard that sees that change while active exits 9 (*user
changed*) and turns the takeover off. A restore is verified (taskbar visible, state as expected) before the record
is deleted; otherwise the record stays, marked restoring, for the next recovery.

Only the primary taskbar is hidden. Secondary taskbars stay visible (a hidden one is shown), so no display is ever
left without a taskbar it has no replacement for.

Exit codes: 0 restored, 2 bad arguments, 3 busy, 4 owner gone (a stale record was restored), 5 setup failed, 6 other
owner, 7 no Explorer (none within 5 s of start), 8 not verified (the 5 s *preparing* deadline passed), 9 user
changed, 10 restore incomplete (record kept), 12 recovered.

### Mechanics

Work areas are never written directly: Explorer recomputes them from the registered app bars and undoes a direct
`SPI_SETWORKAREA` within a second. The guard works with that machinery instead. It:

- switches Explorer's taskbar to auto-hide (`ABM_SETSTATE`), so the taskbar reserves nothing;
- hides `Shell_TrayWnd` with `ShowWindowAsync`, because Explorer can be busy for a second after the state change and
  the guard must stay free to notice its owner ending;
- registers a hidden top app bar for Helios Desktop and verifies its placement with Explorer. Maximized and
  tiled apps start directly below the menu bar. The dock takes no work area and true fullscreen can cover both.
- is per-monitor DPI aware, so the rectangles it registers are physical pixels;
- re-hides and re-verifies after an Explorer restart (`TaskbarCreated`, when it also registers its app bars again),
  a display change (`WM_DISPLAYCHANGE`, which also covers a new primary monitor), resume from sleep
  (`PBT_APMRESUMEAUTOMATIC`) and whenever Explorer shows the tray window (an out-of-context `EVENT_OBJECT_SHOW` hook);
  waits up to 30 s for a missing Explorer before giving up on the session;
- tells Explorer's own reset apart from a user's choice: a restarted Explorer comes back with its saved auto-hide
  setting, so for 10 s after a new taskbar window appears a different state is applied again. Outside that window a
  changed state is the user's, and the guard keeps it and releases (exit 9);
- restores as soon as the owner's process handle is signaled (pid and start time identify the owner, so a reused pid
  is not mistaken for it), with a 1 s budget while the session is ending;
- runs once per session (`Local\HeliosTaskbarGuard`) and logs each phase, with its timing, to `taskbar-guard.log`.

**Taskbar and tray icons** (Quick Access, or the shell's peek event) shows Explorer's taskbar for 12 s, extended
while an Explorer window is in front (60 s at most), so tray icons and notifications stay reachable without faking
them.

### Getting back to Windows

- **Return to Windows**, in the Helios and Power menus and Quick Access, or **Ctrl+Alt+Shift+W** (a registered hot
  key, so nothing else is swallowed): releases the takeover and turns the shell into a minimized window.
- **Helios Recovery**, a Start entry, or `helios-recover` from Run or a terminal: the guard with no arguments. It
  works with Helios Desktop and the hub both closed: it finds every Helios record (the package's LocalState,
  `%LOCALAPPDATA%\HeliosLauncher`, `HELIOS_DATA_DIR`), asks a live guard to let go and waits for it, restores a
  record whose owner or guard is gone, and leaves `taskbar-recovered.json` so Helios Desktop starts with *Replace
  the Windows taskbar* off until the user turns it on again. While the shell runs, Quick Access finds Helios Recovery
  like any other app and Win+R reaches `helios-recover`; once the shell is gone its Windows-key hook is gone too, so
  a tap of Win opens Start.
- **Both dead**: the next start of the shell (`--recover --only-stale`) or of the hub (`RecoverAbandoned`) restores a
  record whose owner and guard are gone; a guard killed alone is adopted by the next guard, which restores the true
  original.
- Corrupt records are moved aside as `taskbar-guard.json.corrupt-<seconds>` and the taskbar is shown.

Takeover is opt-in (`replaceTaskbar` is off by default). A recovery marker or three consecutive failed starts force a windowed start at sign-in even if full-screen replacement was saved.
`scripts/Test-TakeoverRecovery.ps1 -Guard <exe> -Disposable` times each of these routes against a 5 s budget on a
throw-away PC; CI runs it on its runner and uploads `takeover-recovery`. It refuses to run without `-Disposable`.

### Secondary displays

The full-screen desktop opens a wallpaper window with its own bar and dock per non-primary display
(`displays.rs`). It opens without focus at the bottom of the z-order. Display notifications recreate
windows when bounds change and close them on disconnect. **Edit Desktop** on a secondary display
opens the main editor with that display selected.

## Tiling

Helios Desktop tiles ordinary Windows apps itself, with the hub closed. The rules are in the pure `helios-tiling`
crate; `tiler.rs` is the controller and `tiler_win32.rs` runs it on its own thread.

- **Mosaic** is available through Toggle Mosaic layout in Quick Access. It enables tiling if needed and
  toggles the current workspace between Mosaic and Master. Mosaic keeps window order, minimizes the height
  of centered rows and tries columns if rows overflow. Master takes over until natural sizes fit again.
  Edge and Shift drag outlines preview the entire destination layout after a swap. The choice lasts for the workspace session.
- **Layout:** Master + Stack, ported line for line from the hub's `TilingWorkspace`. The golden fixtures in
  `tests/fixtures/tiling/*.json` run against both (`cargo test -p helios-tiling` and `TilingFixtureTests`), so the
  two never drift. Rounding matches C#'s `Math.Round` (ties to even).
- **One tiler at a time:** both tilers take the session mutex `Local\HeliosTiler` before moving anything. While
  Helios Desktop holds it, the hub's tiling stays off and says so.
- **Events, not polling:** an out-of-context WinEvent hook (shown, hidden, minimized, foreground, move/size end) and
  a hidden window for display and work-area changes. Windows are placed with `SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE`,
  so nothing steals focus.
- **What tiles:** resizable, maximizable, unowned top-level app windows from the Alt+Tab set. Dialogs, tool
  windows, topmost, cloaked, elevated (`input_reaches` fails), Helios' own windows and games are left alone. A game
  is a window whose executable sits under a store's install folder (`steamapps\common`, `Epic Games`, `XboxGames`,
  GOG, Riot, EA, Ubisoft, Battle.net). Tiling pauses while a fullscreen game or app has the foreground.
- **Moves are verified:** each placement is checked 250 ms later against the window's DWM frame. A window that
  refuses twice floats; there is no retry loop. If you move or resize a window yourself, Helios forgets its
  original placement; on Stop tiling it restores only the windows that are still where it put them.
- **Drag:** dropping a tile on another swaps them, also across displays; dropping it anywhere else snaps it back.
- **Overlay** (`tile_overlay.rs`, on the tiler thread). Helios animates its own layer, never the apps' windows: each
  window is still placed once, when the layout is decided. After a tiling shortcut a 2 px accent frame glides to the
  focused tile (150 ms), holds 650 ms and fades. While a tile is dragged, a 3 px marker with a faint fill shows the
  tile it will swap with, or a quieter outline on its own tile where it will snap back; on the drop the frame takes
  over from the marker. Window moves are watched only during a drag and only for the dragged window's process
  (`EVENT_OBJECT_LOCATIONCHANGE`). Shift or a pointer within 24 logical pixels of a work-area edge reveals
  rounded zones and targets the closest slot. During a drag a 32 ms check also catches stationary Shift changes.
  The overlay uses click-through, topmost layered tool windows with rounded regions for the targets. It
  never takes focus or appears in Alt+Tab, and while it moves the thread's wait times out once a frame; at rest it
  adds no wakeups. Animation effects off: it appears and disappears in place. A contrast theme draws it in the
  system Highlight color without the fill; Transparency effects off drops the fill. A full-screen game clears it at
  once, like it pauses tiling.
- **Layouts persist** in `tiling-layouts.json`, keyed by workspace and display (the monitor's device interface name,
  not its position). Slots are app identities, never window handles. When a display disappears, its windows move to
  the primary display; when a saved display is missing, the workspace's most recent layout is used.
- **Code workspace:** Alt+Space → *Code workspace* (or Ctrl+Alt+Win+C) opens the editor on the left, the browser top
  right and the AI app bottom right, on the display of the window in front. Nothing is embedded: each role is the
  user's own app, with its own profiles, sign-ins and extensions.
  - **Choosing the apps:** Alt+Space → *Configure Code workspace* replaces the results with three rows (Editor,
    Browser, AI), a small preview of the three tiles, and *Save*, *Open Code workspace* and *Reset to defaults*.
    Enter on a role lists the installed apps (the Start menu's, typed to filter) with *Default (…)* first. Each row
    says what the role gets: the default and its app, the chosen app, or a chosen app that is no longer installed.
    *Save* writes `codeEditor`, `codeBrowser` and `codeAi` in `shell-state.json` (the same atomic write as every
    other setting; nothing else changes) and starts nothing. *Open Code workspace* saves unsaved changes first.
    *Reset to defaults* empties the three choices, which leaves the keys out of the file again. Escape closes the
    app list, then returns to Quick Access's results on the same command, then closes Quick Access. The hub is not
    needed. A value is the app's executable path, or its AppUserModelID for a packaged app.
  - **Defaults:** with nothing chosen, the editor is the hub's coding app (else the first known editor installed),
    the browser is the one Windows opens `https` links with (`AssocQueryStringW`), and the AI app is the first of
    Claude, ChatGPT, Microsoft Copilot, Copilot and Perplexity that is installed.
  - **Running it:** an open window of a role's app is reused (same AppUserModelID or path, or the same executable
    in a newer version folder), including one tiled on another display, which moves over unless that display runs
    the Code workspace itself. Only roles without a window are started, each app once per run, and each started app
    is waited for up to 45 s: running the workspace again meanwhile starts nothing new, and its window takes its tile
    on the workspace's display even if the app opens it elsewhere. When the wait runs out, the notice names the role
    that stayed empty and the rest stays in place; there are no retries. A window the user floated keeps floating
    and is not started again. One app chosen for two roles is started once, and one window never fills two tiles: the
    second role takes a second window of that app when one opens. A chosen app that is no longer installed leaves its
    role empty with a notice; it is never swapped for another app.

Shortcuts are registered only while tiling is on. Each one uses Ctrl+Alt+Win, so no Windows shortcut is taken, and a
chord that another app already holds is reported, not stolen.

| Keys | Action |
|---|---|
| Ctrl+Alt+Win+Arrow | Focus the neighbour |
| Ctrl+Alt+Win+Shift+Arrow | Swap with the neighbour |
| Ctrl+Alt+Win+= / - | Grow / shrink the master |
| Ctrl+Alt+Win+F | Float or tile the focused window |
| Ctrl+Alt+Win+Enter | Fullscreen the focused tile |
| Ctrl+Alt+Win+R | Retile |
| Ctrl+Alt+Win+C | Code workspace |

The palette has *Tile windows* / *Stop tiling windows*, *Code workspace*, *Configure Code workspace*, *Retile* and
*Tiling gaps*. The shell
reports its tiling state to the hub as a `tiling` message with a revision; the hub drops stale or out-of-order
revisions.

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
- Configure Code workspace turns Quick Access into a dialog of that name: the roles and actions are a list box whose
  highlighted row is the active descendant, each named for its role or action with what it holds as its description
  ("Editor", "Zed, left"). The preview is an image whose name reads the layout. Choosing an app is the same list box
  pattern, with the current choice described as such.
- the Control Center is a dialog: tiles are buttons (Bluetooth and Mute are switches with their state), sliders
  report value, range and step and accept Increment, Decrement and SetValue, and the Settings shortcuts are links;
- cards and widgets label their buttons and list items.

Keyboard: Tab and Shift+Tab move through the bar's buttons, the mode tabs, the dock's Helios mark (All apps), app slots and desktops, and
every icon button; Enter or Space presses the focused one. In a tab list (the bar's modes, the Mode widget) only the
selected tab is a Tab stop, and the arrow keys, Home and End select and focus the others.

An accessible Click is delivered as a real click at the element's center, so every click and mouse-down handler
works from Narrator, voice access and UIA tests unchanged. gpui-fast 0.1.20 has no disabled, modal or controls
property: an unavailable menu item or media button says "Unavailable" in its description and ignores clicks, the
desktop under an open overlay stays in the tree, and the dock orb and the Control Center button report
`expanded` without naming what they open. To list the tree, start the shell and walk it with
`System.Windows.Automation` (no input is sent).

Windows settings: the shell follows **Contrast themes**, using the system's own colors with no transparency,
glow or shadow, and **Text size** (type and bar height scale with it). It also follows **Animation effects**
(reduced motion). Changes apply live through `WM_SETTINGCHANGE` and `WM_SYSCOLORCHANGE`, debounced by 250 ms. The
palette and Quick Access hand off to Windows-owned surfaces rather than imitating them:

- Sound output, Bluetooth and network flyouts
- Notifications
- Power options and lock
- Narrator, Contrast themes and Text size settings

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
- **Top bar** keeps the Helios menu and mode tabs on the left and system controls on the right, directly over the wallpaper. A short accent line marks the selected mode. PixelPerch owns the center when active. Otherwise a single floating clock shows the time and date. Up to four tray icons appear beside the status controls, with the rest in overflow. Hover the amber dot to read a shell notice.
- **Control Center** (`views/control_center.rs`, system side in `quick.rs`): Wi-Fi, a Bluetooth toggle (WinRT `Windows.Devices.Radios`), the Helios window mode and G-Helper on ASUS laptops (found running, from a Start menu shortcut or in the usual folders; opened from its own folder so a tray copy shows its window). Sound (Core Audio endpoint volume and mute) and brightness (WMI, built-in panels only) sliders, and links into Windows Settings. Values are read on worker threads each time it opens. Every tile, slider and link is a focus stop: Tab and Shift+Tab cycle inside the panel, arrows move between controls and change a focused slider by one 5 % segment (Page Up/Down four, Home/End off/full), Enter or Space presses a tile, and Escape closes it and returns focus to where it was (or to the app Quick Access was summoned from). Opened from the dock it focuses the first tile; from Quick Access's Sound command, the volume slider.
- **Dock:** the launcher end of the glass takes a light accent tint from the bar palette. Up to three marks indicate open windows. A longer first mark identifies the foreground app. The 52 px targets touch edge to edge and stay put as the artwork lifts up to 5 px and grows from 34 to 41 px. Pointer tracking takes 78 ms independently of the 160 ms lift. Turning off dock zoom or Windows animation effects keeps a static highlight. With an app focused, use the arrows or Home and End to navigate, Enter to activate and Shift+F10 for its menu. The row scrolls to reveal the selected app.
- **Work** starts new profiles with the desktop shortcuts hidden and two single-row cards, Projects and System. The Helios menu's **Show desktop shortcuts** restores the grid, including its Quick Access, All apps and sort controls. Hiding or sorting shortcuts keeps the pins in their saved order. This choice applies only to the Work desktop. Workspace items remain visible. Profiles without `hideWorkShortcuts` keep their grid and saved layout.
- **All apps** opens from the dock's Helios mark, Win in desktop mode or Ctrl+Space, even with both shortcuts and widgets hidden. Type to filter, move with the arrows and press Enter to launch. Escape returns focus to the previous control or the dock mark if it disappeared.
- **Widgets** use 140 px cells with 10 px gaps at normal text size with stock geometry. Enlarged text and custom dimensions keep their theme geometry. The Helios menu offers **Hide widgets**, **Show widgets** and **Edit Desktop**. Edit and Home both restore the column.
- **Auto** packs widgets against the upper-right corner below the bar. It compares horizontal, vertical and compact placements, prioritizing locked widgets, then visible count, then proximity to the corner. In Edit, click Auto to restore manual positions or drag an unlocked widget to switch to Manual. Click Manual to re-enable Auto. Saved Auto and Manual choices survive restart.
- **Widget actions** include toggling the clock to a Monday-first calendar and switching System between current meters and the last 30 readings. Edit exposes position lock, resize and hide alongside drag and drop. Dimmed additions need more free space.
- **Dock clearance** follows the chosen edge. The canvas reserves the dock height and clearance, plus the theme margin for Islands. The grid scrolls inside that space. Widgets that do not fit wait off the canvas until there is room.
- **Scaling:** all sizes are logical pixels, which GPUI scales by the monitor's DPI.
