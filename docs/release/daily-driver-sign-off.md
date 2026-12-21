# Helios Desktop daily-driver sign-off

**Decision — NO-GO for stable or unattended desktop takeover.** Local working tree on Windows 11 x64, build 26300, 2026-12-21. Base commit `a1c08b4da26ffc93fde51e2a06ddb39eb71991d9` predates the changes. No candidate SHA, signed install, hosted run or reference hardware trace was available. No disposable Windows target was connected. Both packages below are unsigned developer builds. No changes were made to the stable thresholds.

## Local verification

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

## Phase checkpoints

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
- **Verified by code** — Doctor checks the active shortcut, parsable theme, look fields, process responses, guard, parking and plugin state. Complete JSON Schema diagnostics, system-wide conflict detection and measured work-area alignment are still missing. Diagnostics export contains summaries and excludes raw logs and memory dumps for privacy.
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
