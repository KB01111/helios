# Helios architecture

See [Native integrations: PixelPerch and WinRust](native-integrations.md) for the [Smooth desktop](smooth.md), selected Windows modules, and their ownership boundaries.

Helios is a productivity-first Windows workspace that also serves as the Windows 11 Xbox mode gaming home. This document records the audit of the existing launcher, the decisions behind the transformation, the platform constraints that remain open, and what is still to do. It describes the code as it is, not as planned.

## 1. Audit of the starting point (v0.4.0)

The repository was a well-structured, single-process WinUI 3 launcher. Everything below was kept and still works; the transformation builds on it.

| Area | What existed | Kept as |
| --- | --- | --- |
| Shell | `MainWindow` and one `Dashboard` page split into partial classes by concern (Library, Input, Overlay, Switcher, Power, Theme, Graphics, Settings) | Same structure; new concerns are new partials (`Dashboard.Workspaces.cs`, `.Desktop.cs`, `.Palette.cs`, `.Bar.cs`, `.Plugins.cs`, `.Lifecycle.cs`) |
| Xbox mode | `XboxMode.cs` wraps `api-ms-win-gaming-experience-l1-1-0` (active, supported, set, change notification), reads `GamingConfiguration`, checks the `windows.gamingApp` catalog; the manifest declares the extension and the `gamingHome` custom capability; single-instance redirect in `App.xaml.cs`; restart-on-crash registration; close guard while Helios is the active home | Unchanged. New: `SessionEnvironment` interprets those facts without conflating them, and a confirmed restart action |
| Graphics | Composition and Win2D: `GraphicsEngine` (profiles, suspension), `Motion` (springs, enter/exit, stagger), `AmbientLight`, `CinematicBackdrop`, `ParticleField`, `AppRing`, `TileEffects`, `TabIndicator`, `HdrBlackLevel`, `FrameRateMeter` | Unchanged and reused. Palette, island, bar activities and plugin widgets animate through `Motion` only |
| Data | `LibraryStore` on SQLite (games, preferences, settings), corruption quarantine, early settings peek | Extended with versioned migrations (`PRAGMA user_version`), workspaces and command history |
| Resource use | `ProcessMode` (EcoQoS and below-normal priority after a 3 s grace), cache trims, compositor suspension while a game runs | Now driven through `SessionLifecycleManager`, and the Win32 return values are verified and logged |
| Tests | 153 xUnit tests on `Helios.Library`, a Pester-style installer test, Windows CI | 210 library tests, 10 cross-language plugin tests, 41 Rust tests; CI adds Rust checks, an audit job and a Native AOT job |

Technical debt found and addressed in this slice:

- `ConsoleTheme` and `UiPreferences` serialized with the reflection-based `JsonStringEnumConverter`, which is incompatible with trimming and Native AOT. They now use source-generated contexts (`HeliosJson.cs`) and produce byte-identical JSON (the existing theme tests pass unchanged).
- The schema had no version; a new table meant ad hoc `CREATE TABLE IF NOT EXISTS`. Migrations are now numbered and transactional, and a database from a newer Helios is left untouched.
- `ProcessMode` assumed `SetProcessInformation` and `SetPriorityClass` succeeded. It now checks both and reads the priority back.
- Home was entirely game-centric.

The desktop's design takes its cues from the Ryoku Arch desktop (a Linux shell): floating bar islands, a clock drawn on the wallpaper, widgets that sit on the wallpaper rather than in a window, a control sidebar, and an accent that can follow the wallpaper. Helios keeps its own look, Fluent icons and controller-first focus.

Debt still open: `Dashboard` is large (each partial is cohesive, but the page owns too much); most P/Invoke still uses `DllImport` (fine for JIT and ReadyToRun, to be reviewed under AOT); `Helios.Graphics` is not yet a separate project.

## 2. Target architecture

```text
┌──────────────────────── Helios shell (WinUI 3, C#/.NET 10) ────────────────────────┐
│ Dashboard: Home (desktop, widgets, dock) · Games (Gaming Center) · Settings        │
│ Dynamic Bar · Dynamic Island · Command Palette · App switcher · In-game overlay    │
│ Graphics engine (Composition, Win2D, Motion) — owns every pixel and animation      │
│ SessionLifecycleManager → ResourcePolicy → ProcessMode, graphics, plugins, Core    │
│ Built-in providers: media sessions (GSMTC), Xbox mode, app discovery, power, HDR   │
│ Helios.Library (pure, AOT-analyzed): models, SQLite store, palette, workspaces     │
│ Helios.Plugin.Client (AOT-analyzed): protocol, pipe client, process supervisor     │
└───────────────────────────────┬────────────────────────────────────────────────────┘
                                │ named pipe, per user, length-prefixed JSON (protocol v1)
┌───────────────────────────────┴────────────── Helios Core (Rust) ──────────────────┐
│ helios-core: on-demand user-session process, Tokio, pipe ACL'd to the user        │
│ helios-plugin-host: Wasmtime component runtime, fuel + epoch deadlines, memory cap │
│ helios-permissions: capabilities and user grants · helios-ipc: protocol types      │
│ helios-cli (`helios`): validate, run, ping, list for plugin authors                │
└────────────────────────────────────────────────────────────────────────────────────┘
        plugins/focus (Helios Focus) — WebAssembly component, WIT world sdk/wit
```

## 3. Decisions

Each decision lists the alternative considered and why it lost.

1. **Keep WinUI 3 and the existing graphics engine; add no second renderer.** Plugin UI is declarative (`sdk/wit/helios-plugin.wit`, `ui` interface): a flat node list that `WidgetView` maps to Helios controls and animates with `Motion`. Rejected: letting plugins render (WebView or their own swap chains), which would add a rendering loop per plugin, break theming and accessibility, and cost GPU time in games. *Amended (December 2026):* the always-on desktop is now drawn by a separate GPUI process, `native/shell`, which draws nothing while idle and keeps the desktop alive when the WinUI hub closes. Plugins still never render. See [gpui-shell.md](gpui-shell.md).
2. **Rust where isolation pays: the plugin runtime and its process.** Helios Core hosts third-party code in Wasmtime, out of the shell's process, so a plugin bug or a runtime bug cannot crash the shell. WinRT features (media sessions, Xbox mode, Game Bar, DWM thumbnails) stay in C#, where the projections are first-class. Rejected: moving app discovery or media to Rust (more interop, no gain).
3. **Helios Core is on demand, not a service.** It starts the first time something needs a plugin (opening the palette, the Plugins page, a workspace with a plugin command), never at startup. It exits with the shell (`--parent-pid`), on request, or after 120 s without a client. Rejected: a Windows service (needs elevation to install, runs when nobody uses it).
4. **Named pipe, JSON, length-prefixed, version-negotiated.** One pipe per user (`helios-core-<SID>`), DACL granting only that user, remote clients rejected, `first_pipe_instance` against squatting, and the client uses `PipeOptions.CurrentUserOnly` to verify the server's owner. 256 KiB frame cap, 8 requests in flight per connection, bounded outgoing queue (events are dropped for slow readers, responses wait), per-request deadline and cancel frames. JSON over a binary format because the volume is tiny (no rendering traffic) and both sides validate it with typed models; `ProtocolTests` and `helios-ipc` tests pin the exact shapes.
5. **Sandbox defaults deny.** Each plugin gets its own store, a WASI context with no preopened directories, no environment, no arguments, no sockets, no name lookup and null stdio; a memory cap; and per-call fuel plus an epoch deadline. The epoch ticker runs only while a call is in flight, so idle plugins cost zero CPU. Capabilities the host cannot enforce in API v1 (files, network, media, clipboard) are refused at manifest validation instead of being accepted and ignored. Process isolation (Core) is crash containment; Wasmtime is the security boundary.
6. **Fault policy.** A trap discards the instance (it is rebuilt on the next call); three faults in ten minutes mark the plugin faulted until the user re-enables it. Core crashes are restarted with backoff (1, 2, 4… up to 30 s); five within two minutes mark Core unavailable until the user retries. A missing `helios-core.exe` is reported, not thrown.
7. **One lifecycle manager.** `SessionLifecycleManager` (pure, in `Helios.Library`) derives the state from inputs (foreground kind, overlay, idle, system sleep, recovery) and exposes a `ResourcePolicy`. The shell applies it to EcoQoS and priority, plugin refresh, Core's priority and Core's own policy (which suspends plugins that asked to sleep during games). Rejected: each subsystem guessing the state from window activation, which is what produced the existing scattered checks.
8. **Workspaces are data; tiling is a shell module, not a plugin.** A workspace is apps, folders, sites and commands with an optional graphics profile. Selecting one filters the Apps shelf; opening one launches only items marked `launchOnOpen`. Window tiling (`Helios.Library/Tiling.cs` for the layouts, `Windows/WindowTiler.cs` for Win32) runs in the shell because it must move other apps' windows and react within a frame, which the plugin sandbox (decision 5) deliberately cannot do. It is event-driven: WinEvent hooks for show, hide, destroy, cloak, minimize, foreground and drag end (never `LOCATIONCHANGE`, which fires on every pointer move), a 60 ms settle to coalesce bursts, one verification pass 450 ms later for apps that maximize themselves, and `SetWindowPos` with `SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOZORDER` only for windows whose tile changed, so a hung app never stalls Helios and focus never jumps. Scrolled-away columns are parked beyond the virtual screen instead of minimized, so their DWM previews keep working in the frames switcher. Rejected: animating real windows into place frame by frame (it makes every app re-lay out at the refresh rate), and a WebAssembly layout plugin (a round trip through Core for every window event, for logic that is a few hundred lines of pure, tested C#).
9. **Home depends on how Helios is shown.** Windowed, the Home preference picks Work, a desktop (the selected workspace's items as icons, a widget column with clock, media, recent games and workspace plugin widgets, and a dock with the palette, the workspaces as desktops and the apps that have windows open; `Dashboard.Desktop.cs`, with the pure rules in `Helios.Library/Desktop.cs`), or Play, the original console home. When Helios fills the screen (Xbox mode Home, or full screen on the desktop, where it stands in for the Windows desktop), Home is the Work/Play shell instead: Work leads with pinned project workspaces and Play offers the live tracked game or the last played game; its tabs change the running session, and the preference supplies the cold-start view. Both use the same SQLite workspace store and the same Control Center. The dock lists windows with the same `TaskWindows` enumeration as the switcher, on a 4 s timer that runs only while the desktop is on screen and Helios is in front, and rebuilds only when the set of windows changes. Rejected: a shell hook for live window events, which would keep running while games are in front for a surface nobody can see then.
10. **AOT readiness first, AOT shipping later.** The libraries build with the trim and AOT analyzers and warnings as errors. The shell keeps ReadyToRun until the AOT package passes the acceptance checks in [native-aot.md](native-aot.md).

## 4. Xbox mode: what Helios reports and why

Helios reads each fact from its own source and never infers one from another:

| Shown as | Source | Never implied by |
| --- | --- | --- |
| Environment: Xbox Workspace / Desktop Workspace | `IsGamingFullScreenExperienceActive` | Helios being full screen |
| Registered as a gaming home | `windows.gamingApp` extension catalog | Being selected |
| Selected as the gaming home | `GamingConfiguration\GamingHomeApp` | A past Game Bar activation (shown separately as a hint) |
| Xbox mode at sign-in | `GamingConfiguration\StartupToGamingHome` | — |
| Startup optimizations | Configured only when Helios is selected and startup is on; always "Helios cannot verify them" | Anything else: Windows exposes no API to confirm what it limited |
| Restart required | `SetGamingFullScreenExperience` returned `ERROR_FAIL_NOACTION_REBOOT` | — |

When a restart is required, **Settings → Gaming Mode** shows **Restart now**, which opens the standard confirmation before calling the existing power path.

## 5. Platform constraints (open)

- **Custom capability in production.** `Microsoft.appCategory.gamingHome_8wekyb3d8bbwe` is granted here by a development SCCD (catalog `FFFF`), which needs Developer Mode at install. Store or enterprise distribution needs a signed SCCD from Microsoft for the publisher. Not resolved; the preview installer remains a development path.
- **Optimizations are not observable.** Windows does not report whether the reboot-based background limits applied, nor whether a third-party home gets every optimization the Xbox app gets. Helios states this rather than guessing.
- **Window tiling in Xbox mode uses ordinary window APIs.** Windows offers no tiling API in Xbox mode; Helios restores and places windows with documented `ShowWindowAsync`/`SetWindowPos` calls and the DWM frame bounds. Not yet verified on a physical Xbox-mode device: whether the full screen experience re-maximizes windows more aggressively than the verification pass handles, and the Win-key chords on builds where Xbox mode reserves some of them.
- **Global media sessions** only include players that publish to System Media Transport Controls. Some browsers expose one session per tab or only the active one.
- **Overlays over exclusive full-screen games** remain limited by Windows; nothing here changes that.
- **Wasmtime on ARM64** builds, but only x64 is tested.

## 6. What needs physical Windows testing

Unit and integration tests cover the logic, the protocol, the sandbox and Core's lifecycle. These require a real machine and are **not yet verified** for this slice:

1. The installed MSIX with `HeliosCore\helios-core.exe` and `Plugins\focus` in the package (Core starting from the package's install folder).
2. Restart into Xbox mode with Helios selected; the new Home in the Work focus; Game Bar Home and Library activations.
3. Media pill and island with Spotify, a browser and Media Player; play/pause/skip; artwork.
4. Palette open latency on reference hardware (the code logs time to first results; the target is under 100 ms).
5. Session states against real games (EcoQoS applied, Core priority lowered, plugin refresh stopped) and frame-time impact with PresentMon — see [performance](../performance/README.md).
6. Sleep and resume with Core running; Core restart after a forced kill while in Xbox mode.

## 7. Continuation plan

In priority order. Each item is a reviewable slice that keeps the build green.

1. **Physical verification** of section 6, and fix what it finds.
2. **Control Center**: the first slice is in (`Dashboard.ControlCenter.cs`): session, radios through `Windows.Devices.Radios` (the package declares `radios`), keep awake (`SetThreadExecutionState`), master volume and mute through Core Audio called by vtable (`Windows/AudioVolume.cs`, like `ShellIcons`, so nothing depends on built-in COM marshalling), the Windows power mode, tiling, HDR and media. The power mode uses `PowerGetEffectiveOverlayScheme` and `PowerSetActiveOverlayScheme`, which powrprof exports for Windows Settings but the SDK does not document; they are resolved at run time and the row hides when they are missing. Still to do: choosing the audio device (`Windows.Media.Devices`), brightness where the display supports it, notifications (`UserNotificationListener`, which needs the user's consent), Xbox mode status and plugin shortcuts.
3. **Bar configuration**: placement, density (compact, floating, minimal), and left/center/right widget slots persisted in `UiPreferences`; CPU/GPU/memory widget via PDH counters sampled only while visible.
4. **Graphics 2.0 extraction**: move `Graphics/*` into `src/Helios.Graphics` (no behavior change), then add `MotionTokens` (durations and springs now inline in callers), a `MorphingSurface` for the island (pill-to-card shape morph with `CompositionRoundedRectangleGeometry`), and a `RenderBudgetManager` fed by the lifecycle policy.
5. **Application overview layouts**: the ring and frames styles exist (`ISwitcherView`); grid and list could follow on the same interface.
6. **Plugin platform**: host interfaces for `notifications` events and, behind new permissions, `media-read` backed by the shell's provider; plugin install/update/rollback (copy to `plugins/<id>/<version>`, atomic switch of a `current` marker, keep the previous version); signature checks for third-party packages; per-plugin config overrides from Settings.
7. **Desktop Workspace** (Phase 6): saved window layouts per workspace and monitor, restored on demand.
8. **Native AOT**: work through [native-aot.md](native-aot.md) and benchmark AOT against ReadyToRun.
9. **More first-party plugins**: System (needs a host interface for counters), Clipboard (needs `clipboard`), Notes and Tasks (need plugin-scoped storage, a new host interface).
