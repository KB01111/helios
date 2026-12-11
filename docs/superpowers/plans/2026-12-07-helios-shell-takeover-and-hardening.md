# Helios shell takeover and hardening plan

**Goal.** Helios becomes the complete Windows shell, Ryoku-style: one desktop, bar, dock, tray, notification center and switcher that replace Explorer's UI everywhere a person looks. Windows keeps running underneath (Explorer process, Start-up apps, toasts, UAC, Settings), and every takeover can be undone, including after a crash.

**Baseline.** `990da70` on master (December 7, 2026). About 48k lines: the WinUI hub (`src/Helios.Launcher`, about 30k lines of C#), the GPUI desktop (`native/shell`, about 11k lines of Rust), and Helios Core and plugins (`native/crates`, `plugins`). There are 259 C# tests and 139 Rust tests.

## 1. Where Helios stands

### What works today

| Area | State | Lives in |
| --- | --- | --- |
| Xbox mode home | Registered (`windows.gamingApp` plus a dev SCCD), routes Game Bar Home and Library, lets you opt into Xbox mode at sign-in, restores the previous home | Hub: `XboxMode.cs`, `Dashboard.HeliosMode.cs` |
| Helios mode without Xbox mode | Covers the screen full screen, hides `Shell_TrayWnd`, expands work areas, restores them on exit and on the next start after a crash | Hub: `ExplorerTaskbar.cs` |
| Desktop: bar, clock, icons, widgets, dock | Implemented **twice**: the WinUI desktop (`Dashboard.Desktop.cs`, `.Bar.cs`) and the GPUI desktop (`views/*`) | Both |
| Command palette | Implemented **twice**: the hub palette (`Dashboard.Palette.cs`, `CommandPalette.cs`) and GPUI Quick Access (`palette.rs`) | Both |
| Control Center | Implemented **twice**, with different features (the hub has HDR, power mode and tiling; GPUI has brightness and G-Helper) | Both |
| Alt+Tab ring and frames switcher | Low-level keyboard hook plus DWM thumbnails, polished in #32 | Hub only |
| Window tiling (dwindle, master, columns) | WinEvent-driven, with pure tested layouts. Master + Stack also runs in Helios Desktop with the hub closed (Dec 8); one session mutex keeps the two tilers apart | Hub; Desktop (`helios-tiling`, `tiler.rs`) |
| In-game overlay, Xbox button, controller | Implemented | Hub, plus the Game Bar widget |
| Media, volume OSD, wallpaper | GSMTC, Core Audio callbacks, TranscodedWallpaper watcher | GPUI (media is in both) |
| Plugins | Sandboxed Wasmtime host in Helios Core over a per-user pipe | Core |
| Release | Master pushes publish **previews** (prerelease, Desktop and Xbox channels, no feed). Stable is a gated promotion of one SHA (Dec 8) | `release.yml`, `promote-stable.yml` |

### What blocks a complete, correct takeover

1. **Two shells, no owner.** The always-on GPUI desktop and the WinUI desktop draw the same surfaces with different features. In Xbox mode and Helios mode the *hub* is the shell (it is the registered home), and the GPUI desktop starts only from its own opt-in sign-in task in a window. The system hooks (Alt+Tab, tiling, the Xbox button) live in the hub, so they disappear whenever the hub closes, which the GPUI design invites.
2. **The GPUI desktop is not yet a desktop window.** It opens `WindowKind::Normal` full screen on `cx.primary_display()` only (`main.rs`). Nothing keeps it at the bottom of the z-order, so clicking it raises it over apps. Secondary monitors get nothing, and monitor or DPI changes are not followed.
3. **There is no tray.** With Explorer's taskbar hidden, notification-area icons (Discord, Steam, OneDrive, VPNs, audio tools) are unreachable. Nothing in the repo hosts or reads `Shell_NotifyIcon`.
4. **There is no notification center.** Nothing uses `UserNotificationListener`, so with the taskbar gone missed toasts are lost.
5. **Work areas are emptied instead of reserved.** `ExplorerTaskbar.ExpandWorkAreas` gives maximized windows the whole monitor, so they cover the Helios bar and dock. No AppBar (`SHAppBarMessage`) is registered.
6. **Crash safety depends on Helios starting again.** The taskbar and work areas come back only on `ProcessExit` or `UnhandledException` in the hub, or on the *next* start. A fail-fast, a kill or a hang leaves the PC without a taskbar until Explorer restarts. Nothing listens for `TaskbarCreated`, so an Explorer restart during Helios mode brings the taskbar back over Helios. The GPUI process has no panic hook, no crash log and no restart.
7. **The Win key is not handled.** In Helios mode, Win still opens Windows Start over a hidden taskbar. The Win+ chords that the tiler uses are unverified on Xbox-mode builds.
8. **Distribution is dev-only.** The gaming-home capability uses catalog `FFFF` (Developer Mode). Without an `.appinstaller` feed, installed PCs never update themselves.
9. **Physical verification is still open.** Section 6 of `docs/architecture/README.md` (Xbox-mode sign-in, sleep and resume, Core restart, real games with PresentMon) has never been run end to end.

## 2. Target architecture

Explorer is never killed. Helios runs over it, hides its UI and replaces each surface with its own. Start-up apps, toast delivery, UAC, File Explorer windows, `ms-settings:` and packaged-app activation all keep working because Explorer is still there. A `Winlogon\Shell` replacement is rejected: it breaks the Run keys, toasts and Store app activation, and nothing would recover the PC after a crash at sign-in.

```text
helios-gpui-shell.exe — THE shell, always on, per user                 Helios.Launcher.exe — the hub, on demand
  per-monitor desktop windows (bottom z-order) + bar AppBar + dock         Xbox-mode home entry point (gamingApp)
  tray host · notification center · Control Center · Quick Access         Games / Play / Settings / in-game overlay
  session guard: hides Explorer UI, restores on exit/crash/TaskbarCreated  heavy WinRT (HDR, Store library, Game Bar)
  system hooks: Alt+Tab, Win key, tiling WinEvents, Xbox button? (§3.4)
              ▲ helios-shell-ipc pipe (protocol v1, extended)  │
              └────────────────────────────────────────────────┘
helios-guard.exe — tiny watchdog (or a job-object sentinel): if the shell dies, restore Explorer's taskbar and work
areas within a second, then restart the shell with backoff
```

**Recommendation: GPUI is the single shell surface.** It is always on, draws no frames while idle, and is isolated from hub crashes. The WinUI desktop, bar, palette and Control Center are retired once GPUI reaches parity. The hub keeps what WinRT does best and what only it can be: the registered Xbox-mode home, Games and Play, Settings, the in-game overlay and the HDR switching.

## Status (December 7, 2026)

| Item | State |
| --- | --- |
| 1.2 Taskbar crash safety | **Done.** `native/shell/helios-guard`, used by `ExplorerTaskbar`, packaged in `HeliosDesktop\`, checked in the MSIX by CI. Verified live: when the owner is killed, the taskbar and its state are restored and the record is removed. When the guard is killed, the next guard adopts the record and restores. Explorer-restart re-hide is implemented but not run live. Phase 1 wrote work areas directly, which Explorer undid; 2.3 fixes this. |
| 1.2b Reversible takeover (Dec 8) | **Code done, live run pending.** One owner per session (`--kind`, exit 6), journaled phases inactive → preparing → active → restoring with an ack only after an outside check, verified restores that keep a user's newer choice, primary-only hiding, a 3-failure budget that returns to a window, Return to Windows (menus, Quick Access, Ctrl+Alt+Shift+W) and Helios Recovery (Start entry, `helios-recover`) with GPUI and WinUI both closed. The hub has no in-process fallback in packaged builds. `scripts/Test-TakeoverRecovery.ps1` times each route; it needs a disposable PC or the CI runner, never this daily PC. Primary-monitor change needs two displays. |
| 1.3 GPUI crash handling | **Done.** `crash.rs` (panic log, abort on UI-thread panic, `RegisterApplicationRestart`, `--restarted` notice) and quarantine of a corrupt `shell-state.json`. |
| 1.4 Hub items from 2026-11-29 | **Already fixed in code** (scan-vs-pin, stale marker, startup toggle, exception handler). |
| 1.5 IPC robustness | **Done.** Truncation and corruption test for shell frames. |
| 1.6 Hook hygiene | **Already satisfied.** The hub's LL hook runs on its own thread and only posts. |
| 2.1 Z-order | **Done.** `zorder.rs`. Verified live: the desktop sits directly above `Progman`, behind every app. Win+D not yet checked. |
| 2.2 Multi-monitor | **Desktop windows done** (`displays.rs`): a wallpaper window per secondary display, following hot-plug and bounds changes. The bar and dock stay on the primary display. Unit-tested; not run live, because this PC has one display. Per-monitor bar placement not started. |
| 2.3 AppBar | **Done** in `helios-guard`. The taskbar is switched to auto-hide (`ABM_SETSTATE`, with the original recorded), and hidden app bars reserve the bar and the dock. Verified live at 150%: the work area is `0,84,2560,1486` while guarding, and the original is restored within a second of the owner being killed or releasing. `ABN_FULLSCREENAPP` needs no handling, because the bars are hidden windows. |
| 2.4 Shell-owned takeover | **Done in the shell** (`takeover.rs`, the `replaceTaskbar` setting, a Quick Access command). The hub still starts its own guard for Helios mode, now as `--kind hub`, so the guard refuses it while Desktop owns the takeover. |
| 2.5 Win key | **Done** (`winkey.rs`, `winKey` setting). Unit-tested; not exercised live, because the tests send no keystrokes. |
| 2.6 Session events | **Lock, switch and disconnect done** (`session.rs`). The guard re-hides and re-verifies on resume (`PBT_APMRESUMEAUTOMATIC`) and display changes. |
| 4.3 Auto-update | **Done.** `scripts/New-AppInstaller.ps1` writes `Helios-Desktop.appinstaller`, now only for a promoted stable release. It points at the Desktop package. |
| 4.3b Channels and stable promotion (Dec 8) | **Code done; promotion BLOCKED on maintainer setup.** The Desktop channel has no Xbox custom capability, so it installs as a standard user (`Set-PackageChannel.ps1`, `Build-Package.ps1`, both channels built and checked in CI). `release.yml` publishes previews only. `promote-stable.yml` is gated on: the exact SHA on master, CI green, the acceptance matrix, the pinned signing identity, `signtool verify /pa`, and the verified feed. The lifecycle harness is `Test-PackageLifecycle.ps1`. To promote, the maintainer needs the signing secrets, `HELIOS_SIGNING_THUMBPRINTS`, the `stable` environment and a passing matrix. See `docs/release/README.md`. |
| M2 Workspace with the hub closed (Dec 8) | **Code done, live run pending.** Tiling is owned by GPUI (`helios-tiling`, `tiler.rs`, `tiler_win32.rs`). Master + Stack has golden fixtures shared with C#, verified, refusing windows float, placement restore that respects user moves, per-display layouts and the Code workspace. See the Tiling section of `gpui-shell.md`. Live tiling is not run on the dev PC, because it would move the user's own windows. |
| M3 Daily tasks and system accessibility (Dec 8) | **Done in code.** Native handoffs: network, notifications, power options and Settings pages. The shell follows contrast themes, Text size and reduced motion live. A Narrator and UIA pass on hardware is pending. |
| 3.3 Tray host (Dec 11) | **Done in the shell** (`tray.rs`, `views/tray.rs`, `trayIcons` setting). A topmost `Shell_TrayWnd` that forwards every message to Explorer's, `TaskbarCreated` re-add, click callbacks for versions 0–4, the taskbar's promoted icons in the bar and the rest behind a chevron. The guard, the hub and the shell skip it by the `HeliosTrayHost` property. Verified live with `HELIOS_SHELL_TRAY=always` (9 real icons decoded and drawn). Clicking icons and engaging behind a hidden taskbar not yet run on hardware (disposable PC). Balloon messages are forwarded, not drawn. |
| 3.4 Notification center (Dec 11) | **Done** (`notifications.rs`, `views/notifications.rs`, the `userNotificationListener` capability). Bell with a count in the bar, history newest first, open the app, dismiss, clear all, consent and no-package states. Verified live: the real history drawn. **Focus mirroring done**: the bell and the center show when Windows Focus is on (`IsFocusActiveChanged`; Focus usually silences banners, but people can keep them, so Helios does not claim it). Starting or ending Focus from Helios is impossible: `FocusSessionManager`'s start and stop are a Limited Access Feature (verified 0x80070005), so Helios links to Focus settings. |
| 3.5 Network (Dec 11) | **Wi-Fi done** in the Control Center (`wifi.rs`, Native Wifi plus `Windows.Devices.Radios`): connected network, nearby list, join with a saved profile, radio switch, the 24H2 location-access state (the manifest declares `location`). **VPN status done** (Dec 11): the connections that are up, listed under the networks (Windows' PPP connections and clients' tunnel adapters). **Bluetooth devices done** (`bluetooth.rs`): paired devices from Plug and Play in about 70 ms, connected first. Headphones, speakers and headsets connect and disconnect in place through the audio driver; other devices open Bluetooth settings, because Windows offers apps no general connect. Connect not exercised on hardware here. |
| 3.6 Audio (Dec 11) | **Output device and microphone done** (`quick.rs`): the device list with `IPolicyConfig` for every role, mic mute on both capture roles. **Per-app volume done** (Dec 11, `IAudioSessionManager2`): one row per app with its icon as mute, a slider and the level. |
| 3.1 Tiling tile (Dec 11) | **Done**: a Control Center tile toggles the shell's tiler. |
| 3.7 OSDs | **Power notices done** (`power.rs`): charger in or out, low and critical battery, from `WM_POWERBROADCAST`. **Brightness pill done** (Dec 11) from `GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS` notifications, verified live. **Input language pill done** (Dec 11) from `HSHELL_LANGUAGE`; not seen live, because the checks send no keys. **Layout detection incomplete:** `store.rs` suppresses switches between layouts with the same language ID before emitting an event. |
| 3.9 Virtual desktops | **Already satisfied.** Windows on another virtual desktop are DWM-cloaked, and `task_windows` skips cloaked windows, so the dock, the switcher and Quick Access follow the current desktop. Helios workspaces became **dock desktops** instead (see 3.1 parity), not Windows virtual desktops, which have no documented API for creating or switching. |
| 3.10 Search | **Done.** Settings pages and recent files (`system_search.rs`), plus the Windows Search indexer (Dec 11, `SystemIndex`): indexed files rank after apps, commands and settings. Quick Access requests up to eight indexed files; `views/palette.rs` reserves up to three slots for them, and more may appear when other results leave room. Quick Access also does arithmetic (`calc.rs`) and browses paths (`C:\`, `~\`, `%APPDATA%`; `file_search.rs`). Verified live. |
| 3.1 Shell parity (Dec 11) | **Done in the shell.** Control Center tiles for **HDR** (`hdr.rs`, DisplayConfig advanced colour, verified reading On) and **power mode** (`power_mode.rs`, the powrprof overlay, verified against the registry). **Workspaces as dock desktops**: the hub writes each workspace's items (apps resolved to a Start entry, Steam URI or path) into `shell-projects.json`, and the dock switches the desktop's tiles. **Plugins**: plugin commands in Quick Access, `dynamic_bar` widgets in the top bar, their `island` activities (a pill opens the plugin's live activity with its controls) and `workspace` widgets as cards on a workspace's desktop, all over Helios Core (`plugins.rs`, `views/plugin_surface.rs`), verified live with the Focus plugin. Plugins need Core, which the hub starts. Retiring the WinUI desktop waits on the open question below. |
| 3.8 Touch and handheld (Dec 11) | **Done in code.** The touch keyboard (`touch.rs`, `ITipInvocation` plus `IFrameworkInputPane`) opens with Quick Access and All apps when the last input was touch or pen, or the PC is in tablet posture; verified showing and hiding live. **Edge swipes** (`edge.rs`) in full screen: left opens Quick Access, right the Control Center, top the notifications; Windows' own edge gestures are turned off for the shell window. The **controller** (`controller.rs`, XInput) drives focus with the D-pad and stick, A and B, X for the context menu, the bumpers for Tab, Start for Quick Access, Back for the Control Center. Swipes and the controller are unit-tested only: this PC has no touch screen or controller. |
| 3.2 Xbox-mode handoff | **Not started: needs hardware.** The spike needs a PC in Xbox mode on build 26300+, to see whether the full screen experience tolerates a home that hides itself and relaunches it. |
| 4.1 Accessibility | **Done for the shell's surfaces.** gpui-fast 0.1.20 already ships AccessKit with `accesskit_windows`. The bar, dock, Quick Access, All apps, Control Center, menus, cards and widgets now have roles, labels and states. Verified live through UI Automation (51 named nodes on the windowed desktop). Not yet tested with Narrator by a person, and high contrast and text scaling are not handled. |
| 4.2 Performance budgets | **Shell budgets in CI** (`scripts/Measure-ShellIdle.ps1`, the `gpui-shell` job). On the 24-thread dev PC the release shell showed its window in 0.25–0.6 s. The quiet visible desktop drew 1–1.5 fps (the live widgets) at 0.08 % of the machine; minimized it drew 0 frames at 0.02 % of the machine. The hub cold-start p95 and PresentMon behind a game are not started. |
| 4.4, Phase 5 | Not started. Phase 5 is the hardware matrix; it also covers tray clicks, the tray behind a truly hidden taskbar, packaged permission prompts, Bluetooth connect, swipes and the controller. |

## 3. Plan

Each phase is a set of reviewable PRs that keep CI green. Phases 1 and 2 can run in parallel. Phase 3 depends on the decision in 3.0.

### Phase 1: Harden what ships now (first priority)

1. *(Already in place: the `gpui-shell` job in `windows.yml` runs fmt, clippy, tests, the release build and an MSIX content check on every PR.)*
2. **Crash safety for the taskbar.**
   - Add a `TaskbarGuard` record (hidden bars, saved work areas, owner PID) written *before* hiding.
   - Add a watchdog: a tiny `helios-guard.exe` that waits on the owner's process handle and restores on any exit, including fail-fast and Task Manager kills.
   - Listen for `RegisterWindowMessage("TaskbarCreated")` to re-hide after an Explorer restart while Helios mode is on.
   - Tests: kill -9 the owner, `taskkill /f /im explorer.exe` followed by a restart, and a monitor unplugged mid-session.
3. **GPUI crash handling.** Add a panic hook that writes `shell-crash.log` to the data folder, `RegisterApplicationRestart` (the hub already does this), and a "safe" start after a crash (Windows wallpaper off, widgets default). Replace `unwrap`s on asset and IO paths (`icons.rs:112` and others) with logged fallbacks.
4. **Hub hardening items still open from the 2026-11-29 plan**: activation races before the presenter is ready, the stale `gaming-home.seen` interpretation, the startup toggle's failure path, scan-versus-pin races in `RefreshLibraryAsync`, and narrowing the global exception handler. Each gets a regression test.
5. **Resilience tests for the IPC and state files.** Fuzz `helios-ipc` frames and `theme.json` and `shell-state.json` parsing (truncated, oversized, unknown `type`). Write state atomically with temp-plus-rename, and quarantine corrupt files the way `library.db` already is.
6. **Hook hygiene.** Make sure the low-level keyboard hook callbacks never block (Windows silently drops hooks that time out, per `LowLevelHooksTimeout`), re-install them after a timeout is detected, and log hook loss. Also handle UIPI: elevated windows can't be tiled or hooked, so state that in the UI instead of failing silently.

### Phase 2: Make the GPUI desktop a real desktop (Windows integration)

1. **Z-order.** In desktop mode, handle `WM_WINDOWPOSCHANGING` to stay at `HWND_BOTTOM` (never above app windows, even when clicked) and keep `WS_EX_NOACTIVATE` on non-input regions. Verify Win+D, Show Desktop and Aero Shake. A spike compares bottom-most against parenting to Progman/WorkerW (the Lively Wallpaper approach) before picking one.
2. **Multi-monitor.** Give each display a desktop window with wallpaper and widgets, and draw the bar and dock on the primary display, configurable per monitor. Follow `WM_DISPLAYCHANGE`, `WM_DPICHANGED` and hot-plug. Desktop windows on unplugged displays close cleanly.
3. **AppBar instead of emptied work areas.** Register the top bar (and optionally the dock) with `SHAppBarMessage(ABM_NEW/ABM_SETPOS)` so maximized windows stop below the bar. Answer `ABN_FULLSCREENAPP` so the bar steps aside for games and full-screen video. Remove `ExpandWorkAreas` once the AppBar owns the space. Keep the occlusion logic for pausing work.
4. **Explorer UI takeover owned by the shell.** Move `ExplorerTaskbar` (hide and restore of both tray windows) into the shell plus `helios-guard`, driven by one setting: *Replace the Windows taskbar* (off, Helios mode only, or always). The hub asks the shell over IPC instead of hiding the taskbar itself.
5. **Win key.**
   - A lone Win press opens Quick Access or All apps, configurable. It is detected in the LL hook as Win down then Win up with no other key, and the menu-suppression trick stops Start from opening.
   - All Win+ chords pass through untouched (Win+L, Win+V, Win+Shift+S, Win+G, Win+F11), except the tiler's own chords when tiling is on.
6. **Session events.** Handle lock and unlock (`WTSRegisterSessionNotification`), suspend and resume (`PowerRegisterSuspendResumeNotification`), Fast User Switching, RDP and a console reconnect (resolution change), and stop all sampling while locked.

### Phase 3: Single shell, then the missing OS surfaces

**3.0 Decision (needs your call): which process owns the always-on system hooks?**
- **(A, recommended)** Move Alt+Tab, Win key, tiling and Xbox-button handling into the GPUI shell (Rust). The pure layouts in `Helios.Library/Tiling.cs` and `AppSwitcher.cs` port 1:1 with their tests; the `rust-anything` record, diff and gate flow fits. The hub can then really be on demand.
- **(B)** Keep the hub resident and hidden as a hook host. Less work now, but it keeps the .NET and XAML runtime always resident (100 MB or more) and ties hook uptime to the heaviest process.

Phase 3 items:

1. **Shell parity, then retire the WinUI desktop.** Bring the hub's extras to GPUI: HDR tile, power mode, tiling tile, workspaces as dock desktops, the plugin widgets and activities (render the declarative `ui` nodes in GPUI), and the palette's calculator, path browsing and plugin commands. After that, delete `Dashboard.Desktop/.Bar/.Palette/.ControlCenter` and the "classic Home in a window" preference, which removes roughly 3 to 4k lines and one of the two sources of truth.
2. **Xbox-mode handoff.** When Windows activates the hub as the gaming home, it makes sure the shell is running (full screen, desktop mode) and presents Play or Games only on request. **Spike first:** does the full screen experience tolerate a home that hides itself or stays minimized, and does it relaunch the home? Record what happens on build 26300+.
3. **System tray host.** Implement the ManagedShell / Cairo technique:
   - Register a topmost-ordered `Shell_TrayWnd` so `Shell_NotifyIcon` finds Helios first, and forward every message to Explorer's tray so Explorer stays consistent.
   - Handle `NIM_ADD/MODIFY/DELETE/SETVERSION`, balloon messages and the click callbacks (`NIN_SELECT`, `WM_CONTEXTMENU`, including version 4 semantics).
   - Broadcast `TaskbarCreated` so running apps re-add their icons.
   - Show tray icons as a bar island with overflow.
   - Highest-risk item: spike it first, in isolation.
4. **Notification center.** Use `UserNotificationListener` (package identity plus the `userNotificationListener` capability, which needs the user's consent): a history list, dismiss, Do Not Disturb that mirrors Windows Focus, and a badge on the bar. Windows still draws toasts itself, and Helios never suppresses them.
5. **Network and Bluetooth flyouts.** Add a Wi-Fi network list and connect (`Windows.Devices.WiFi`, the `wiFiControl` capability), plus VPN status. Show paired Bluetooth devices with connect and disconnect, and keep the pairing hand-off to Windows Settings.
6. **Audio.** Add output device selection (`IPolicyConfig` is undocumented: resolve it at run time and hide the row if it's missing, like the power overlay), per-app volume (`IAudioSessionManager2`) and microphone mute.
7. **OSDs.** Add brightness (the WMI path already exists) and keyboard layout or IME switching (the Win+Space indicator). Add low-battery and charger-plugged pills.
8. **Touch and handheld.** Invoke the touch keyboard (TabTip, `ITipInvocation`) for text fields in the shell, add edge swipes for the Control Center and Quick Access, and make the controller drive the GPUI shell (for parity with the hub's `Controller.cs`).
9. **Virtual desktops.** Filter the dock and switcher by `IVirtualDesktopManager::IsWindowOnCurrentVirtualDesktop` (documented). Optionally map Helios workspaces to virtual desktops.
10. **Start-menu-class search.** Add recent files (`shell:Recent`) and the Windows Search indexer (`SystemIndex` over OLE DB) behind the palette's existing ranking. Add Settings pages by name (`ms-settings:` URIs).

### Phase 4: Accessibility, performance, release

1. **Accessibility in GPUI.** Check what `gpui-fast` 0.1.20 exposes to UI Automation. If the answer is nothing, a shell is unusable with Narrator: add an AccessKit adapter or a UIA provider for the shell window, and test with Narrator, high contrast and text scaling. **Blocking for "complete".**
2. **Performance budgets in CI.** Turn the README's targets (idle 0 redraws, hub cold start p95 2 s or less, hidden CPU 0.2% or less) into a scripted, headless check on the release build (the `HELIOS_SHELL_FRAME_LOG` and `HELIOS_INSPECT` paths already exist). Run PresentMon against one reference game with the shell running.
3. **Auto-update.** Publish an `.appinstaller` next to each release MSIX (an update check on launch, plus background checks), so installed PCs follow releases. Bump the GPUI shell inside the same package so both processes always match protocol versions.
4. **Production capability.** Apply to Microsoft for a signed SCCD for `gamingHome`. Until it arrives, ship two channels: *Preview* (dev SCCD, Developer Mode, Xbox-mode home) and *Desktop* (no custom capability: Helios mode over Explorer, installable without Developer Mode).
5. **Native AOT for the hub** (per `native-aot.md`). It matters less once the hub is on demand, so it stays last.

### Phase 5: Physical qualification

One matrix, run on the release candidate and recorded in `docs/xbox-mode-compatibility.md`:
- Clean install and upgrade.
- Sign-in to Xbox mode and to Helios mode.
- Explorer restart, a shell kill and a hub kill, each followed by recovery.
- Sleep and resume (S3 and Modern Standby).
- Two monitors, plugged and unplugged.
- Tray icons from Discord, Steam and OneDrive, and notifications from Teams or Outlook.
- Games: one Steam, one Xbox, one anti-cheat title, with PresentMon.
- Narrator.
- RDP.

## 4. Suggested order of PRs

1. Taskbar crash safety plus `TaskbarCreated` (1.2) and the GPUI panic hook (1.3).
2. GPUI bottom z-order plus the AppBar (2.1, 2.3).
3. Spikes, each a throwaway branch with a written result: tray hijack (3.3), the FSE home that hides itself (3.2), GPUI accessibility (4.1).
4. Decision 3.0, then move the hooks (A) or the resident hub (B).
5. Multi-monitor (2.2), Win key (2.5), session events (2.6).
6. Tray host, notification center.
7. Shell parity, then retire the WinUI desktop.
8. Flyouts, audio, OSDs, touch, virtual desktops, search.
9. Accessibility, auto-update, qualification matrix.

## 5. Open questions

- **3.0:** where the always-on hooks live (A: move them into GPUI, recommended; B: a resident hub).
- **Default for *Replace the Windows taskbar*.** Recommended: on in Helios mode and Xbox mode only, with *always* as an opt-in. With *always*, Helios replaces the taskbar on the regular desktop too.
- **Retiring the WinUI desktop.** Confirm the hub should lose its own desktop and "classic Home in a window" once GPUI has parity.
