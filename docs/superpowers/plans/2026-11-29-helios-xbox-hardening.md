# Helios Xbox hardening and keyboard-first gaming Implementation Plan

**Goal.** Ship Helios as a selectable Windows Xbox-mode home on qualified PCs, then add a compact in-game Home overlay and make the launcher comfortable to use with a keyboard and mouse.

**Architecture.** Keep the WinUI 3 MSIX launcher, the SQLite library, and single-instance activation. Windows owns the Xbox-mode picker and native Home and Library commands. An optional Game Bar widget provides the in-game overlay. Helios uses the same Home and Library destinations for the widget and its own quick menu.

**Stack.** C#, .NET 10, WinUI 3, Windows App SDK, MSIX, SQLite, xUnit and the Xbox Game Bar SDK for the widget. The launcher targets Windows 11 24H2 or later on x64. Qualify native Xbox-mode integration by Windows build and the settings exposed on the device.

## Baseline on November 29, 2026

| Scope | Evidence |
| --- | --- |
| Current source `d79f250` | Release x64 launcher project built with zero warnings and errors. All 62 library tests passed. The [Windows workflow](https://github.com/KB01111/helios-xbox/actions/runs/46075236760) passed for this commit. `dotnet build Helios.slnx -c Release -p:Platform=x64` fails because the solution has no x64 configuration. The project-level commands used in CI work. |
| Windows picker | On Windows build `26300.10075`, the registered v0.2.0 development package appears as **Helios Launcher** under **Spel → XBOX-läge → Välj hemapp**. Both Helios and Xbox appear in the `windows.gamingApp` catalog. Xbox was selected and Xbox-mode startup was off. |
| Installed development preview | The package binary identifies source `25d040f`. `helios-launcher://library` opened a responsive Library window with four available entries. `helios-launcher://home` redirected to the same process and window. The cold activation log measured 1,443 ms to window load. This is one measurement on the installed development build. |
| Current feature coverage | Steam and Windows title discovery, manual executables and shortcuts, search and filters, favorites and recent launches, themes and import/export, desktop sign-in, full-screen presentation, Xbox-mode status, and power and battery controls are implemented. The library tests cover data, state and parsing. |
| Native acceptance still open | Signed installer and upgrade on a clean profile, cold Xbox-mode sign-in with Helios selected, native Game Bar Home and Library routing, gameplay and return to Helios, controller reconnect, sleep/resume, and crash recovery on target hardware. The Home and Library URI tests exercise routing logic in isolation. |
| Distribution | GitHub Releases lists v0.1.0 as the only download. Its tagged manifest predates the gaming-home declarations. Current source and the local development package carry manifest version 0.2.0.0. The next downloadable installer needs its own qualification. [GitHub Releases](https://github.com/KB01111/helios-xbox/releases) |

## 1. Qualify the Xbox-mode home package

**Files.** `src/Helios.Launcher/Package.appxmanifest`, `src/Helios.Launcher/CustomCapability.SCCD`, `src/Helios.Launcher/Helios.Launcher.csproj`, `scripts/Install-Helios.ps1`, `Helios.slnx`, `.github/workflows/windows.yml`, `README.md`, `docs/xbox-mode-compatibility.md`.

- [ ] Produce a self-contained x64 MSIX for the candidate commit. Verify its signature and SHA-256, inspect the packaged manifest and SCCD, and record the source SHA and package AUMID. Preserve the package identity across upgrades. Exercise the project commands in CI and add the missing x64 solution configuration if the solution remains a supported entry point.
- [ ] Test install and update with Developer Mode initially on and initially off. Verify the development descriptor, install result, actual registration and post-install launch. Restore the original Developer Mode value after success or failure. Confirm that install-only leaves Windows startup and the current home preference as found.
- [ ] Fix `-HomeOnly` in `Install-Helios.ps1` so an absent `-StartInXboxMode` preserves startup state. Reproduce with startup initially `1` and verify that an explicit start request sets `1`. Reject `-StartInXboxMode` with install-only when no home change is requested, or expose startup as a separate explicit action. Align help and README with the accepted syntax.
- [ ] Show registration, selected home, Xbox-mode activity and startup as separate values in **Settings → Xbox mode**. Link directly to `ms-settings:gaming-fullscreen`. Resolve the current package AUMID, query the `windows.gamingApp` catalog, and handle unknown, missing, registered and selected states. Put the supported Windows Settings picker in the main flow. Keep the registry path for documented preview rollback and troubleshooting.
- [ ] On a clean profile with the same picker as this PC, install the signed package and confirm **Helios Launcher** is listed. On qualified hardware, select Helios, test entering and leaving Xbox mode without reboot, then test a cold sign-in with startup enabled. Verify Game Bar Home, Game Bar Library and Task View when Helios is closed and already running. Confirm a game can return to Helios and that switching back to Xbox works with either startup setting. Record absence of the picker separately on Windows builds that expose only the Xbox-mode enable toggle.
- [ ] Qualify any broadly distributed native-home build against Microsoft’s capability requirements. Until a distribution route is confirmed, describe the verified registration as development-preview support. A desktop full-screen package can remain a viable distribution option for systems without a working picker. [Microsoft Xbox mode setup](https://support.microsoft.com/en-us/servicing/os/windows/docs/2025/10/windows-gaming-full-screen-experience) · [Microsoft custom capability authorization](https://learn.microsoft.com/en-us/windows-hardware/drivers/devapps/faq-on-custom-capabilities)

**Exit evidence.** Record package SHA, OS and Game Bar versions, picker listing, selected home, cold native activation, both Game Bar routes and rollback. Update the install guide to match the verified downloadable artifact.

## 2. Fix activation, power recovery and current library bugs

**Files.** `src/Helios.Launcher/App.xaml.cs`, `src/Helios.Launcher/MainWindow.xaml.cs`, `src/Helios.Launcher/Dashboard.Intro.cs`, `src/Helios.Launcher/Dashboard.Settings.cs`, `src/Helios.Launcher/Dashboard.Power.cs`, `src/Helios.Launcher/Dashboard.Library.cs`, `src/Helios.Launcher/Windows/XboxMode.cs`, `src/Helios.Launcher/Windows/Power.cs`, `src/Helios.Launcher/Windows/WindowsGameLibrary.cs`, `src/Helios.Library/LaunchRequest.cs`, `src/Helios.Library/GamingHomeState.cs`, `src/Helios.Library/LibraryStore.cs`, and the matching library test files.

- [ ] Exercise overlapping Home and Library activations before the main window exists, during the intro, and while a game has focus. Queue the latest explicit destination until the window can consume it. Preserve one process and one main window, avoid replaying the intro on warm activation, and restore the desktop window preference when Windows leaves Xbox mode. Add a regression for cold Home followed by Library before the presenter is ready.
- [ ] Treat `gaming-home.seen` as last observed evidence. `GamingHomeState` currently interprets a missing registry value as a positive match when the marker exists, and displays Xbox as the default name if neither exists. Assert that an unknown selection is displayed as unknown, a known AUMID wins, and changing home or reinstalling cannot turn a stale marker into a current selection. Surface active mode and selected home independently.
- [ ] Fix the startup toggle's failure path. `StartupChanged` disables it before the request and never re-enables it if the request throws. Verify the UI reflects Windows’ current value after a denied or failed request, a user can retry when allowed, and admin policy states still render correctly.
- [ ] Reproduce a pin or removal during the Windows inventory scan. `RefreshLibraryAsync` snapshots the pins, later writes a complete scan, and can commit stale results over a newer edit. Re-read current pin intent at commit or discard a superseded result and queue a refresh. Test add-during-scan, remove-during-scan, partial scans and a disconnected Steam library. Keep SQLite writes and inventory I/O off the input path. Preserve favorites, history, manual paths and existing theme settings across upgrades, and retain the recovered database for diagnostics.
- [ ] Confirm and report three launch outcomes accurately: the provider rejected the request, the provider accepted the handoff, and a game was observed to open where there is reliable evidence. Verify Steam, Xbox/Store, `.exe` and `.lnk` with a known working title or app in each category. Compare Xbox/Store results with the title’s own Windows shortcut, and check that a failed launch leaves the library responsive and allows retry.
- [ ] Narrow the global UI exception handler to explicitly recoverable failures. Make unexpected initialization or rendering failures diagnosable and verify that WER restart returns to a usable shell after an eligible crash. Test desktop escape and deliberate exit with Xbox mode on, first with Helios selected and then with another app selected.
- [ ] Test S3 and Modern Standby independently. `PostMessage` success on the S0 display-off path means that the request was posted. Validate actual standby and wake with a target device and SleepStudy, and make the UI reflect what the verified path does. Test held buttons, Bluetooth reconnect and dock or monitor changes after wake. Defer any scan triggered while Helios is in the background.

**Exit evidence.** Focused regression tests and a native run covering transitions, launches and recovery. Record activated destinations and whether the foreground transition succeeded. Retain separate timings for first window, usable dashboard and ready library.

## 3. Make the launcher keyboard and mouse first

**Files.** `src/Helios.Launcher/Dashboard.xaml`, `src/Helios.Launcher/Dashboard.xaml.cs`, `src/Helios.Launcher/Dashboard.Input.cs`, `src/Helios.Launcher/Dashboard.Theme.cs`, and `src/Helios.Launcher/Windows/Controller.cs`.

- [ ] Add a visible **Home menu** button and an app-scoped accelerator. Make `Ctrl+K` focus normal text search, keep `F11` for the desktop presentation mode, and give `Escape` a predictable close/back order. Restore focus to the opening control when the menu closes. Keep the Windows `Win+F11` experience available.
- [ ] Support a logical tab order, visible focus, wheel scrolling over shelves and grids, pointer-friendly tile menus, and a direct **Play** action. A user can reach launch, favorite, filter and settings with either keyboard or mouse. Keep typing, selection, right-click, and Tab traversal usable in search, dialogs and menus. Avoid scroll jumps and focus loss when refreshed tiles keep the same game ID.
- [ ] Show keyboard and mouse hints by default. Switch to controller hints after deliberate controller input and restore the keyboard hints after a key or click. Preserve the controller on-screen keyboard and controller navigation, with an option to choose hint behavior and to disable controller input. Verify that one button press results in one action and a held button on resume cannot launch a title.
- [ ] Check keyboard-only operation, Narrator, high contrast, reduced motion, 100% and 150% scaling, and 800p, 1080p and ultrawide layouts. Keep the existing themes and ensure the quick menu and confirmation dialogs remain fully reachable at compact heights.

**Exit evidence.** From a cold launch, complete search, favorite, play, return, settings and desktop exit using only keyboard, only mouse, and only a controller. Record any command reserved by the OS in Xbox mode.

## 4. Build the in-game Home overlay

**Files.** Add `src/Helios.GameBarWidget/` with its own UWP XAML app, manifest and **Helios Home** view. Add a focused launcher-side Home-menu partial and update `README.md` and `docs/xbox-mode-compatibility.md` with entry points and the compatibility matrix.

- [ ] Start with a Game Bar-hosted widget for the in-game path. Register `microsoft.gameBarUIExtension` and use the SDK’s widget activation and visibility events. Open with `Win+G` and select or favorite **Helios Home**. Where Windows assigns the controller Xbox/Guide button to Game Bar, use the same widget and retain Game Bar’s built-in Home separately.
- [ ] Put **Back to game**, **Helios Home** and **Library** first. Dismiss via Game Bar's supported controls and verify the game regains focus. Send the two Helios destinations via `XboxGameBarWidget.LaunchUriAsync` and the existing `helios-launcher` URI, with a clear install or activation error if Windows rejects it. Keep power confirmations in the main app. Give the widget no library scan, game-tracking poll, or artwork pipeline.
- [ ] Use the in-app Home menu for direct pointer and keyboard access while Helios is foregrounded. Start with Game Bar's existing shortcut for in-game invocation. If the desktop needs a one-chord alternative, qualify an opt-in configurable `RegisterHotKey` path with conflict handling and focus restoration in borderless/windowed games. Scope a separate always-on-top window to compatible desktop play only. Preserve Windows ownership of the Xbox button and system hotkeys.
- [ ] Verify the widget's lifecycle on reveal, dismiss and repeat open, with Helios closed and running. Test desktop and Xbox mode, main and secondary monitors, borderless and exclusive fullscreen where Game Bar can render, and an anti-cheat-protected title. Keep integration at the Windows window and Game Bar layers. [Game Bar widget registration](https://learn.microsoft.com/en-us/xbox/game-bar/guide/pkg-manifest) · [Widget lifecycle and URI launch](https://learn.microsoft.com/en-us/xbox/game-bar/api/xgb-widget) · [Game Bar fullscreen limits](https://learn.microsoft.com/en-us/xbox/game-bar/known-issues) · [Win32 hotkey constraints](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey)

**Exit evidence.** A player opens the widget during gameplay, clicks Library or Home, and returns to the game through the Windows path on each qualified configuration. Dismissing without picking a destination leaves the game running and gives input back to it. Overlay availability is explicit in unsupported display modes.

## 5. Measure gaming overhead before release

**Files.** `src/Helios.Launcher/Dashboard.xaml.cs`, `src/Helios.Launcher/Dashboard.Library.cs`, `src/Helios.Launcher/Tile.cs`, `src/Helios.Launcher/Windows/ProcessMode.cs` and the widget’s view lifecycle.

- [ ] Capture repeatable desktop and Xbox-mode traces with Helios closed, backgrounded, foregrounded, and the overlay cycling. Keep overlays demand-loaded. Stop scan dispatch, backdrop work and controller polling while gameplay has the foreground. Keep the last loaded library usable immediately on return and defer rescans until foreground or player request.
- [ ] Measure private bytes, working set, CPU time, GPU activity, disk I/O and frame-time percentiles over at least three matched runs. `ProcessMode` currently requests a compacting generation-2 collection and a working-set trim on backgrounding. Keep either operation only if traces show a net improvement across background and return latency. Reduce decoded artwork size or retention when it accounts for the measured cost.
- [ ] Use provisional release targets on the reference PC of p95 ≤2 s from process start to usable launcher, p95 ≤200 ms to reveal an already loaded overlay after invocation, and a mean of ≤0.2% total CPU over five minutes with Helios hidden during gameplay. Require zero periodic library scans or controller polls behind a game, no steady overlay rendering when hidden, and no reproducible p99 game frame-time regression above 3% against the matched baseline. Record actual numbers and hardware for every target.

**Exit evidence.** Run the Release build and library suite, verify hosted Windows CI, install and activate the candidate MSIX, then run the native Xbox-mode, overlay, lifecycle and performance checks on that same candidate. Record unsupported cases and keep the preview label for any path that lacks native qualification.

Run the local build and test commands sequentially because both restore `Helios.Library`.

```powershell
rtk dotnet build src/Helios.Launcher/Helios.Launcher.csproj -c Release -p:Platform=x64 -p:SelfContained=true
rtk dotnet test tests/Helios.Library.Tests/Helios.Library.Tests.csproj -c Release -p:Platform=x64
```

## Implementation verification for the v0.3.0 preview

| Check | Result |
| --- | --- |
| Source and packaging | The Release x64 solution built with zero warnings and errors. All 66 library tests and the installer argument checks passed. The separate UWP widget built and packaged through Visual Studio MSBuild. Launcher packaging produced the MSIX and reported that `mspdbcmf.exe` was unavailable for a separate symbols package. The preview signatures match the public certificate and the downloads have SHA-256 checksums. |
| Windows registration | The signed launcher install encountered `0x800B0109` because Windows did not trust the preview certificate. The same launcher and widget payloads ran as Developer Mode registrations. The launcher retained its existing package family and library. Windows enumerated **Helios Launcher** in `windows.gamingApp` and **Helios Home** in `microsoft.gameBarUIExtension`. |
| Launcher interactions | `Ctrl+K` focused the search box and `Ctrl+Shift+H` opened the Home menu. The settings UI reported the installed registration, selected home, startup and controller options. The launcher’s Home and Library links reused the same window. |
| Xbox mode | On Windows `26300.10075`, selecting Helios and entering Xbox mode eventually succeeded after a delayed Windows response. The app stayed responsive while waiting. Windows delivered the native `windows.gaming:///home` route to the running Helios window, and the **Desktop** action left Xbox mode. The previous Xbox selection and startup setting were restored. |
| Game Bar widget | Game Bar started the installed widget and rendered its **Back to game** tooltip. In-game focus return and the end-to-end widget button actions remain to be validated. |
| Startup | Three local process-cold runs reached an interactive dashboard in 1,759 ms, 1,818 ms and 1,997 ms. These samples include the intro and do not establish p95 or sign-in performance. |
| Background | A 30-second minimized desktop sample reported zero CPU time above Windows' process accounting resolution with below-normal priority. It retained about 104 MiB of private memory and a 200 MiB working set. The five-minute gameplay and frame-time targets require a game benchmark. |
| Native release qualification | Native Home did not relaunch the closed app during the bounded test and the native Library URI did not reach the launcher in that run. Cold sign-in, actual Game Bar button routing, sleep/resume, controller reconnect and frame-time testing remain open. Hosted CI for the implementation branch has not run. |
