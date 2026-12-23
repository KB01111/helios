# Helios Desktop daily-driver sign-off

**Decision — NO-GO for unattended desktop replacement and stable promotion.** The 2026-12-21 feature-freeze check started at `cbe0008b8cab14236a3de791d8b08da0b33348df` and incorporated the two review workflow commits through `4d255a4194b30a9cc6a4a5ba91f4b29dd856b721`. The base SHA alone cannot identify the modified binaries. Windows 11 Pro x64 build 26300, Ryzen AI 9 HX 370, Radeon 890M, .NET SDK 11.0.101. Only the working console was available. No change was made to the user's startup entries, taskbar or home app.

## Feature freeze verification

- Tray keyboard menus use the icon's screen coordinates. Overflow respects the upper or lower bar. Dock pins retain first occurrence order and failed window activation and unavailable media commands surface a notice. Custom media and clock widgets yield to a ready island outside layout editing. Saved positions survive fallback.
- Both the guard and shell check that the title area is reachable on a remaining work area. Normal and minimized tiling releases also check the saved target. The Win32 tiler excludes disabled windows, modal frames and tool windows. Display changes, DPI changes and automatic resume trigger work area checks.
- Only the Desktop sign-in task requests saved takeover. It requires full screen, taskbar replacement and an unspent failure budget. Recovery suppresses replacement. A second sign-in launch leaves an existing shell alone. Opening a trial from the Hub still requests a window. The acknowledgement timeout covers the guard's owner, Explorer and verification waits. A failed recovery marker write prevents a successful recovery verdict.
- `helios doctor --json` checks the startup JSON object and selected field types. A running shell reports Quick Access registration and the active primary display reserve. A null result means unavailable or inapplicable. Additional space reserved by another app bar is permitted. `doctor --fix` creates a missing theme and asks the guard to repair stale state. It leaves malformed theme and shell settings intact and does not change user shortcuts or take over live guards. `recover` explicitly requests Windows restoration.

| Command | `native` | `native/shell` |
| --- | --- | --- |
| `cargo fmt --all --check` | 0 | 0 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 0 |
| `cargo test --workspace --locked` | 0, 77 passed | 0, 462 passed, 6 ignored |
| `cargo build --release` | 0 | 0 |

- Three ignored tests passed separately for Windows known folders, Recycle Bin and Space preview. The crash fixture ran through its parent. The two interactive tests for the tile overlay and touch keyboard remain unrun. The guard recovered a private invisible HWND after the parking process exited. The visible Explorer taskbar has a separate recovery test.
- An island crash test under concurrent build load observed a readiness timeout instead of an early exit. The crash fixture now uses the production readiness deadline and disables command interpreter AutoRun. The distinct stuck-window test retains its short deadline. Both passed on rerun.
- `dotnet build Helios.slnx -c Release -p:Platform=x64` exited 0 with zero warnings and errors. `dotnet test Helios.slnx -c Release -p:Platform=x64 --no-build` exited 0 with 557 library tests and 15 plugin tests passed, zero skipped. The plugin tests used the built Core executable and Focus WASM. The ReadyToRun publish exited 0. All seven PowerShell harness suites passed, including recovery and idle verdict tests. The package channel suite required the Windows PowerShell module path to find Get-FileHash. It also passed in PowerShell 7.

### Desktop build and windowed checks

- The unsigned Desktop MSIX 0.5.0.0 passed `Build-Package.ps1` and `Test-PackageContents.ps1 -VerifyBuild`. Its SHA-256 is `d5aaff2f5d7cfa9e259eec56ce692ca4c9a19efa6c56f94a7ba650a9894bc255`. The packaged GPUI executable matched the passive logging build byte for byte. Packaging reported one warning about missing `mspdbcmf.exe` and did not generate a symbols package. A trusted signature is required before installation.
- `Test-PixelPerchSmoke.ps1` exited 0. The real process was ready in 1.3 seconds, restarted with one process, released its keys and left no child behind after a shell crash or repeated readiness failures. The island itself stays hidden in a preview window. `Test-OperatorSmoke.ps1` exited 0 for creation, rename, selection and deletion of an empty scratch workspace and return to Desktop.
- The CLI found a readable local theme and startup settings, both companion binaries, no guard record and no orphaned windows. In a separate scratch profile, a sign-in launch without taskbar opt-in opened a window. The connected doctor reported Alt+Space registered, takeover off and a null reserve check. Real login activation and the active work area remain unverified.
- `Test-TakeoverRecovery.ps1` refused to change Explorer without `-Disposable`. No scenario ran on the user's computer. Its verdict tests passed. A temporary inactive Win32 desktop shares the user's Windows session and cannot isolate a real takeover.

### Rendering evidence

The initial console idle run was invalidated by pointer movement. On an inactive Win32 desktop, process enumeration identified a visible 50 × 50 input indicator as the main window. The idle harness now selects the largest visible GPUI window belonging to the test process and checks the handle again before minimizing it. Earlier idle counts using the unverified handle are excluded from this decision.

With the corrected harness and both budgets set to zero, startup took 239 ms. Over 60 seconds with the default live widgets and frame readout, the unminimized shell logged **85 frames** (1.42 fps, 0.048% CPU). Minimized for 60.1 seconds it logged **0 frames** (0.039% CPU). Strict idle failed with exit 1. This counts shell draws, including the readout's own updates. GPU presentation while hidden still needs a hardware trace.

A separate control kept the frame readout enabled, set `HELIOS_SHELL_TIME=11:00` and showed only Projects with the telemetry widget hidden. It recorded **0 frames** over 60.1 seconds unminimized and **0 frames** over 60.0 seconds minimized (exit 0). This control changed both clock and widget inputs and cannot establish which caused individual redraws. The live configuration still fails the zero-frame requirement.

With the Release shell at 1600 × 960 on the inactive desktop, three runs each posted 400 synthetic mouse moves across the top and bottom of the GPUI client. The draw histogram logged 1,333, 1,274 and 1,187 draws during those respective intervals, with maxima of **6.611, 9.839 and 10.428 ms**. Each exceeds the strict 4.16 ms target. These are GPUI draw samples including concurrent UI updates. They do not measure display presentation or physical input latency. An earlier run against the input indicator was discarded.

#### Follow-up with passive logging

The frame logger can now sample the same cumulative histogram without showing or updating the performance counter. The idle harness leaves that counter off and retains the live widgets. Logging remains opt-in via `HELIOS_SHELL_FRAME_LOG`. A hidden counter with logging disabled has no sampling task.

The Release rerun with `-MeasureSeconds 60 -MaxVisibleFps 0 -MaxHiddenFrames 0` started in 223 ms. It logged **23 draws** in 60 seconds unminimized (0.38 fps, 0.036% CPU) and **0 draws** in 60 seconds minimized (0.015% CPU). Exit 1 is the correct verdict for the strict visible budget. The System widget samples every two seconds and redraws changed displayed values. The clock can change at the minute boundary. Freezing these inputs would invalidate a live-desktop test.

Repeating the same synthetic input with passive logging produced 1,570, 1,610 and 1,578 draws with maxima of **5.796, 8.159 and 6.988 ms**. In 20 of 85 sampling intervals at least one draw reached 4.16 ms, compared with 78 of 83 intervals in the earlier run. The maximum still fails in all three runs. These interval counts cannot establish a per-frame failure rate.

### Outstanding acceptance

All 18 [gates](acceptance-gates.json) remain blocked for promotion on this working tree. A blocked matrix for the base SHA passed structural validation (exit 0) and failed promotion (exit 1). A signed installation and an isolated interactive Windows session are required for the [live checklist](desktop-daily-driver-checklist.md). Test slow Explorer startup and rollback, third-party tray menus, Electron and packaged app grouping, rapid Alt+Tab, UAC, actual taskbar and work area restoration, occupied workspace removal, mixed DPI, hot unplug, HDR, sleep, lock and game exit. Measure the interaction budget below 4.16 ms and verify zero idle redraws with frame logs and a presentation trace. No new polling was added.

### Changed files and scope

| Phase | Files | Local evidence |
| --- | --- | --- |
| 1 | GPUI `views/tray.rs`, `views/dock.rs`, `views/media.rs`, `media.rs`, `widget_grid.rs`, `store.rs`, `state.rs`, `pixelperch.rs` | Panel bounds, saved pins, island fallback, process exit and restart tests |
| 2 | Shared `parking.rs`, GPUI `tiler.rs`, `tiler_win32.rs`, guard `guard.rs` | Detached display and caption bounds, process exit, recovery and policy tests |
| 3 | GPUI `main.rs`, `takeover.rs`, `store.rs`, `state.rs`, `win32.rs`, guard `guard.rs`, CLI `main.rs` and both `operator.rs` files, Launcher `App.xaml.cs` and `DesktopShellStartup.cs` | Sign-in policy, recovery marker handling, work area geometry, configuration and operator tests |
| 4 | GPUI `views/telemetry.rs`, `scripts/Measure-ShellIdle.ps1`, this sign-off, [GPUI architecture](../architecture/gpui-shell.md) | Passive logging, window selection, packaging, strict idle and synthetic hover measurements |

### Building and enabling the Desktop candidate

1. From the repository root run `pwsh -File scripts/Build-Native.ps1 -Desktop` and `pwsh -File scripts/Build-Package.ps1 -Channel Desktop -Output artifacts/Helios-Desktop.msix`.
2. Use the trusted, signed Desktop candidate for this build. Verify the signature and install on a disposable Windows 11 PC with `pwsh -File scripts/Install-Helios.ps1 -Package ./candidate.msix`. The local unsigned build cannot be used for standard-user acceptance.
3. Open Helios Desktop in a window and run `helios doctor --json`. Check the shell connection, shortcut registration, guard, startup fields and island availability. Close Helios before the recovery harness.
4. Only in that disposable session, run `$pkg = Get-AppxPackage KB01111.HeliosLauncher` and `pwsh -File scripts/Test-TakeoverRecovery.ps1 -Guard (Join-Path $pkg.InstallLocation 'HeliosDesktop/helios-guard.exe') -Disposable`. Verify every scenario and the actual Windows taskbar and work area.
5. After release acceptance, install the same signed candidate on the target machine. Choose **Replace the Windows taskbar in full screen**, press **F11**, then enable **Helios Desktop** in Windows Startup apps. On the next sign-in confirm `workAreaMatchesReserve` is true. Use **Ctrl+Alt+Shift+W** to return to Windows and disable the startup entry. Run `helios recover` if the shell cannot respond.

## Previous local verification before the feature freeze

The remaining baseline results, package hashes and timing samples in this section were recorded on an earlier working tree based on `a1c08b4da26ffc93fde51e2a06ddb39eb71991d9`. They cannot qualify this build.


The following commands ran from each Rust workspace independently. Exit codes refer to the final run for each source change. Logs and JSON reports are local build outputs under `native/target/verification`.

| Command | `native` | `native/shell` |
| --- | --- | --- |
| `cargo fmt --all --check` | 0 | 0 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 0 | 0 |
| `cargo test --workspace --locked` | 0, 76 passed | 0, 454 passed, 6 ignored |
| `cargo build --release` | 0 | 0 |

The separate ignored-test run passed known-folder resolution, Recycle Bin query and the Space preview. The remaining three are a child crash fixture invoked by its parent test, an on-screen tiling overlay and the touch keyboard. The last two still need an interactive session.

- **Verified by test** — Stage draft persistence, legacy shell-state defaults, focus fallback, repeated settled Glide updates at 240 Hz, parking owner checks, monitor removal geometry and a real guard recovery fixture. The isolated window fixture's subsecond assertion does not time the Explorer taskbar.
- **Verified by test** — The CLI returned JSON for status and doctor, reported a missing guard without modifying its record, preserved the existing theme on invalid import and omitted a private crash marker from diagnostics. Against a windowed shell it selected a scratch workspace, rejected an unknown ID without switching, returned to Desktop and rejected a windowed retile. A temporary Core and renamed Focus fixture went from ready to disabled to ready with no grants. The CLI observed the disabled and re-enabled states across two Core restarts.
- **Verified by test** — `dotnet build Helios.slnx -c Release -p:Platform=x64` exited 0 with zero warnings and errors. `dotnet test Helios.slnx -c Release -p:Platform=x64` exited 0 with 556 Library and 15 Plugin tests passed, zero skipped. Set `HELIOS_CORE_EXE` and `HELIOS_FOCUS_WASM` to the absolute paths of the release Core and built Focus module. Both analyzer projects and the separate Game Bar widget MSBuild package succeeded. The local .NET SDK was 11.0.101. CI uses 10.0.x.
- **Verified by test** — Built Focus from `native` with `cargo build --release --locked --target wasm32-wasip2 --manifest-path ../plugins/focus/Cargo.toml`. Validated both SDK schemas as Draft 2020-12, the parsed Focus manifest and all three theme presets and exports. The vendor tree was unchanged. The PixelPerch release build with `--features helios` passed. Its standalone test suites were not run.
- **Verified by test** — The seven PowerShell suites for Install-Helios, New-AppInstaller, Measure-ShellIdle, Test-TakeoverRecovery, Set-PackageChannel, Test-AcceptanceMatrix and Test-PackageLifecycle exited 0. The harness tests use fixtures. Running the destructive scenarios is a separate step.
- **Verified by test** — Both `Build-Package.ps1` runs and their content checks passed for version 0.5.0.0. They checked channel capability separation, recovery and operator aliases, startup, Core, Focus, GPUI, guard and PixelPerch. During an overlapping rebuild, Cargo hit Windows sharing error 32 on Core and the original content-only check accepted a stale CLI. The serial Cargo retry exited 0. The new SHA-256 comparison rejected it and its regression fixture passed with both PowerShell editions. The package mutex now covers verification and copying. Each MSIX build warned that `mspdbcmf.exe` was unavailable for a symbols package.
- **Verified by test** — Windowed PixelPerch reached readiness in 1.6 s. The shell retained Ctrl+Space while the island restarted. Ctrl+Shift+F stayed free globally, the island registered its control chord, and the saved configuration hash held. Restart left one island. Forced shell termination and a stalled child left none.

- **Verified by test** — ReadyToRun and Native AOT publishes both exited 0 with no IL or CsWinRT warnings. MakePri found the WinUI theme resource in the ReadyToRun index. The off-screen Hub and a windowed GPUI process shared a fresh library. The CLI created, renamed, selected and deleted an empty workspace, then observed Desktop as active. This passed against both publishes. The Hub did not take ownership of Explorer during inspection. Populated desktops and installed Xbox activation still require separate testing.

### Unsigned local packages

Both packages are in `artifacts/packages`. All eight payload hashes in each matched the native release executables, PixelPerch license and Focus files. These digests identify only this local run. Signing changes the package digest.

| Package | SHA-256 |
| --- | --- |
| `Helios-Desktop-local-x64.msix` | `bcd6267352fca5142054aaa23b45b2013b2eecbdeffc6fc3c466fec68bc0cef8` |
| `Helios-Xbox-local-x64.msix` | `266a7fff513a90e213d3175ddeb1d37f189a25e6c1c05ca70b8abccae47de717` |

### Local windowed performance

The samples overlapped other builds. The script counts shell frames including telemetry updates. These measurements do not separate live data changes from redraws caused by animation. No installed GPU trace or interactive percentile measurement was taken.

| PixelPerch | Startup | Visible frames in 60 s | Visible CPU | Hidden frames in 60 s | Hidden CPU |
| --- | ---: | ---: | ---: | ---: | ---: |
| Enabled | 439 ms | 3 | 0.030% | 0 | 0.060% |
| Disabled | 362 ms | 87 | 0.044% | 0 | 0.038% |
| Disabled again | 325 ms | 81 | 0.035% | 0 | 0.020% |

All three runs passed the script with `-MaxHiddenFrames 0`. **Strict visible idle remains open.** Repeat on a quiet machine with the same live widgets, record input and widget changes, and correlate the frame log with Ctrl+Shift+F. Do not infer the cause or the island's CPU use from these shell samples.

## Previous phase checkpoints

| Phase | Main files changed | Local result and outstanding smoke |
| --- | --- | --- |
| 1 · Input and views | GPUI `state.rs`, `store.rs`, `media.rs` and views for Stage, Files, Overview, apps, cards, desktop, dock, Control Center, notifications, Places, media, top bar and shared input | 445 shell tests passed at checkpoint. Draft Save, Cancel and Reset, launch feedback, folder drop, seek and guarded close actions added. Exercise every control with physical input. |
| 2 · Process boundaries | GPUI `ipc.rs`, `plugins.rs`, `views/osd.rs` | 447 shell tests passed. Bounded waits, reconnect and OSD handoff added. Check live native handoffs, tray, dock and hotkey ownership. |
| 3 · Recovery | `parking.rs`, guard `guard.rs`, GPUI `crash.rs` | 450 shell tests passed. Recovery rebases disconnected placements and retries windows without waiting per HWND. Test Explorer and display transitions on an isolated PC. |
| 4 · Operator | Native CLI, Core registry, IPC shell protocol, theme import, guard arguments and recovery, GPUI store and dispatch, Hub `Dashboard.ShellHub.cs` | Targeted CLI and Core tests, guard tests and 451 shell workspace tests passed. Exercise live recovery, permissions, populated workspace deletion and placement. |
| 5 · Release | GPUI focus, Glide, Files, palette, overview and workspace state, WinUI welcome, settings, inspection, WinRT collection targets and RingGauge, manifest and project, build and smoke scripts, CLI tests, Windows workflow and docs | See final totals above. Validate standard-user install, startup ownership, accessibility and performance on the signed candidate. |

## Remaining engineering work

- **Verified by code** — Workspace changes are owned by the connected Launcher. Selecting a workspace can run with it closed. Deletion still needs a verified migration before the saved workspace disappears, including failed moves, elevated apps and process death. WM requests report dispatch rather than completed placement.
- **Verified by code** — Stage draft actions, file drops, launch feedback, media seek and focus return have implementation coverage. Full controller parity, focus capture across native popups, a unified ring, drive and pin workflows, file drag operations, project reordering and root changes in GPUI remain incomplete or unverified.
- **Verified by code** — Window properties retain recovery data across a shell process death and disappear with a destroyed HWND. The takeover record is on disk. Live Explorer, monitor topology, suspend, RDP, game handoffs, forced termination and the subsecond recovery objective remain open. Panic metadata covers Rust panics. Native fatal faults and raw memory dumps are outside this report.
- **Verified by code** — Doctor checks the active shortcut, parsable theme, look fields, process responses, guard, parking and plugin state. Complete JSON Schema diagnostics, system-wide conflict detection and installed work-area alignment checks are still missing. Diagnostics export contains summaries and excludes raw logs and memory dumps for privacy.
- **Verified by code** — Welcome links to a windowed trial and Windows Xbox mode settings. Desktop and island choices continue in the shell. There is no single verified action that undoes every startup, home and taskbar setting across both stacks. Validate failed task lookup, policy-controlled startup, overridden home and interrupted rollback before claiming that guarantee.

## Daily-driver checklist

Every row below has status **Requires live Windows 11 manual smoke check**. Numbers reference the [source checklist](desktop-daily-driver-checklist.md) in order. The local tests above are supporting evidence only. Use a standard account on an approved disposable Windows 11 x64 machine with the signed Desktop candidate installed. Record package hash, OS, GPU, scale, display layout and an artifact per row. Leave `HELIOS_SHELL_ISLAND` unset. Close the Hub for rows 1–4 and 6–8. Inspect the actual taskbar and work area at each recovery.

| Row | Steps and acceptance observations |
| --- | --- |
| 1 · Files | Open from Desktop and Shift+F10 with places hidden. Compare configured known folders, browse and filter a nested folder, copy by Ctrl+C and menu, open, refresh with F5, navigate back, escape and check focus after Quick Access. Test over 200 entries and Explorer fallback. |
| 2 · Windows and audio | Include two windows from one app. Restore a minimized window, close a highlighted target, verify selection stability. Open Explorer, Task Manager and Search, mute, change output and check bar and OSD. |
| 3 · Takeover | Enable in a window, confirm Explorer remains, press F11, temporarily show the taskbar, restore permanently, check tray and maximized bounds. Repeat with guard unavailable and confirm replacement is refused. Re-enable for recovery. |
| 4 · Switcher | With three apps test tap, hold, reverse, Alt-up, Enter, Esc and immediate reopen. Close the highlighted app and select a minimized one. Check Windows fallback with one app and with the setting off. |
| 5 · Ownership | Open Hub and close it during a held chord. Enter and leave Helios Gaming Mode. Confirm WinUI owns the gaming chord and Windows handles preview and other GPUI views. |
| 6 · Code | Use Alt+Space then Code. Check editor left, browser upper right and AI lower right. |
| 7 · Reflow | Open three apps, switch workspace and close one. Check remaining placements. Delete an occupied workspace and confirm every window is reachable. |
| 8 · Drag | Drag across zones. Compare marker and final bounds and confirm no movement until release. |
| 9 · Island toggle | Toggle on, off and rapidly on again. Check immediate clock fallback and a single process. |
| 10 · Island crash | Kill only the test island. Check clock, restart and repeated failure notice. Hide and show to retry. |
| 11 · Stalled island | Set `HELIOS_PIXELPERCH` for the test process to a windowless sleeper. Confirm three attempts, clock, notice and no child on Return to Windows. Clear the override. |
| 12 · Reserved key | Set the island search key to Alt+Space. Verify Helios receives it before and after a live config edit and never rewrites the user's binding. |
| 13 · Return | Use the menu and Ctrl+Alt+Shift+W, then Hub and standalone Helios Recovery separately. Time restoration, maximize a window and check all edges for gaps. |
| 14 · Shell crash | Kill the test shell while windows are parked and tiled. Confirm original positions or reachable fallback bounds, Explorer work area, visible taskbar and no surviving island. |
| 15 · Explorer restart | Restart Explorer in the disposable session while Helios runs. Return to Windows and check the new taskbar. |
| 16 · Accessibility | Compare all three themes at the same DPI and wallpaper. Test Aquatic, Night sky, larger text, animations off and transparency off on dock, Quick Access and switcher. Include Narrator and keyboard/controller focus return. |
| 17 · DPI | Use displays at 100% and 150%. Check bar, island and dock, change primary, unplug, reconnect, toggle HDR, lock, resume and reconnect over RDP. |
| 18 · Idle | Repeat the 60 s shell tests below on a quiet PC. Record island CPU separately. Confirm hidden presents with GPU tracing and inspect the settled frame readout. |
| 19 · Game | Benchmark full-screen and borderless play with and without Helios. Check island hiding, suspended layout, Alt+Space, Alt+Tab, Ctrl+Shift+H and exit reconciliation. |

For rows 9–12 inspect `Get-Process pixelperch -ErrorAction SilentlyContinue`, top bar, clock, Quick Access, Ctrl+Space and Ctrl+Alt+Win bindings after each step.

## Stable evidence matrix

All 18 gates are **BLOCKED** for promotion. The matrix passed structural validation with exit 0. Adding `-ForPromotion` returned exit 1 as expected. Keep [the gate definitions](acceptance-gates.json) authoritative. A green local process exit cannot replace a required evidence class.

| Gate IDs | Missing evidence |
| --- | --- |
| `test-suites`, `tiling-parity`, `shell-ipc` | Hosted CI on the exact candidate SHA, including both golden suites, no-Hub reconnect and malformed frames. |
| `takeover-recovery` | Every recovery scenario on CI or disposable Windows. The repository ceiling is 5 s. Also enforce the requested stricter subsecond limit. |
| `takeover-live`, `hub-closed-workflow`, `native-handoffs`, `accessibility` | Installed VM or hardware checklist, failed-start protection, per-display tiling, Bluetooth, network, notifications, tray, lock and power surfaces, UIA and Narrator. |
| `standard-user-install`, `clean-install`, `upgrade`, `interrupted-update`, `rollback`, `uninstall` | Two signed Desktop versions, unelevated account, Developer Mode off, clean starting image and complete lifecycle report. |
| `perf-palette`, `perf-workspace-return` | Hardware input-to-results under 100 ms and return under 250 ms. |
| `perf-hidden-gpu`, `perf-game-fps` | Hardware GPU trace with zero hidden presents. Average FPS loss below 1% and 1% low loss below 2% compared with Windows. |

## Reproduction and sign-off order

1. From the repository root, build and run the non-destructive checks. Close any existing Helios desktop first. Keep the pointer away from the test window. Run in a fresh PowerShell session.

```powershell
pwsh -NoProfile -File scripts/Build-Native.ps1 -Desktop
pwsh -NoProfile -File scripts/Test-PixelPerchSmoke.ps1 -Report perch.json
$shell = 'native/shell/target/release/helios-gpui-shell.exe'
pwsh -NoProfile -File scripts/Measure-ShellIdle.ps1 -Shell $shell -MeasureSeconds 60 -MaxHiddenFrames 0 -Report idle-on.json
$env:HELIOS_PIXELPERCH = 'off'
try {
    pwsh -NoProfile -File scripts/Measure-ShellIdle.ps1 -Shell $shell -MeasureSeconds 60 -MaxHiddenFrames 0 -Report idle-off.json
} finally {
    Remove-Item Env:HELIOS_PIXELPERCH -ErrorAction SilentlyContinue
}
```

The operator smoke below requires PowerShell 7.4 or newer and the unpackaged outputs from the ReadyToRun and Native AOT steps in [windows.yml](../../.github/workflows/windows.yml). Run with the normal Hub closed.

```powershell
pwsh -NoProfile -File scripts/Test-OperatorSmoke.ps1
pwsh -NoProfile -File scripts/Test-OperatorSmoke.ps1 -Hub artifacts/aot/Helios.Launcher.exe
```

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:d032d3477a0b2619ac1c6e01c9e6857bb652a422747a65d3fc34ce7f55d76d93 -->

2. On a **disposable** Windows image only, start with Helios uninstalled and two signed Desktop packages in the current folder. Run lifecycle first. These commands remove packages, change taskbar settings and restart Explorer.

```powershell
pwsh -NoProfile -File scripts/Test-PackageLifecycle.ps1 -Previous .\previous.msix -Current .\candidate.msix -Disposable -Report lifecycle.json
```

Copy `lifecycle.json` to storage outside the disposable image and verify the copy before resetting the image. Use that copy as lifecycle evidence in the matrix.

After the reset, verify that `candidate.msix` matches the release manifest, then extract the signed candidate into a fresh directory with the Windows SDK's `MakeAppx.exe`. Run the recovery check with the packaged guard:

```powershell
$unpacked = Join-Path $PWD ("candidate-unpacked-" + [guid]::NewGuid())
MakeAppx.exe unpack /p .\candidate.msix /d $unpacked
if ($LASTEXITCODE -ne 0) { throw 'Could not unpack the signed candidate.' }
pwsh -NoProfile -File scripts/Test-TakeoverRecovery.ps1 -Guard (Join-Path $unpacked 'HeliosDesktop\helios-guard.exe') -Disposable -BudgetMilliseconds 999 -Report takeover-recovery.json
```

Copy `takeover-recovery.json` to persistent storage for the matrix.

<!-- /coderabbit-ai-generated:v1 -->

3. Install the signed candidate for manual testing. Compare the hash with the release manifest. Check that the alias resolves to the installed package before using it. Complete rows 1–19, including an explicit Ctrl+Alt+Shift+W escape test and recovery with both GUIs closed. Use the test process IDs only.

```powershell
Get-FileHash .\candidate.msix -Algorithm SHA256
Add-AppxPackage -Path .\candidate.msix
Get-AppxPackage KB01111.HeliosLauncher
Get-Command helios.exe
helios.exe status --json
helios.exe doctor --json
Get-Process helios-gpui-shell,helios-guard,pixelperch -ErrorAction SilentlyContinue
```

4. For row 10 use `Stop-Process -Id $islandPid -Force` with the verified test PID. For row 14 use `Stop-Process -Id $shellPid -Force`. For row 15 use `Stop-Process -Name explorer -Force` only in the disposable session. Check the actual taskbar and work area, then test `helios.exe recover --json` separately. Preserve the journal and logs on any failure.
5. On reference hardware press Ctrl+Shift+F, exercise the dock, overview, drag, switcher and palette at 240 Hz and capture frame timings. Require draw time below 4.16 ms during interaction and `idle · 0 redraws` after settling. Check game and shell presents separately using [the performance procedure](../performance/README.md). Capture each island CPU delta over the same 60 s. Repeat the fixed game scene three times per configuration.
6. Attach logs and recordings for each row, record the candidate SHA and environment in the matrix, then run the promotion validator. Preserve any failed or blocked result.

```powershell
$sha = git rev-parse HEAD
powershell -NoProfile -File scripts/Test-AcceptanceMatrix.ps1 -Matrix acceptance-matrix.json -Sha $sha -Markdown acceptance-matrix.md -ForPromotion
```
