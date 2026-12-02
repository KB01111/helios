# Helios Xbox Work and Play Shell Implementation Plan

> **For agentic workers:** Use `superpowers:executing-plans` to implement and verify one task at a time. Steps use checkboxes for tracking.

**Goal** — Make Helios a wallpaper-led, keyboard-first Windows home for AI development and gaming inside Xbox mode.

**Architecture** — Extend the existing WinUI `Dashboard` with Work and Play views that share navigation, theme resources, the command palette, and window switching. Use the existing workspace store, game launch and tracking paths, and session resource policy. Windows continues to own Xbox mode and delivers the native Home and Library activations to Helios where the device supports it.

**Tech stack** — WinUI 3, C# and .NET 10, Windows App SDK, SQLite, Windows shell and Game Bar integration, and the existing composition and motion system.

## Scope and acceptance

- **Work** opens on pinned project folders and restores the active workspace. A project can open in File Explorer, open a terminal at its root, launch a supported terminal coding agent there, or open the configured coding app. T3 Code remains the default when discovered. The palette finds projects, coding tools, and the same shell commands as the visible controls.
- **Play** puts a verified running game first, then the last played available game, then the library action. The existing game shelf sits below the primary action. Resume activates a live game window. Play uses the existing launch pipeline and retains its game-specific behavior.
- **Shared shell** uses original Helios artwork, a compact status bar, a quick-access dock, and a single panel for audio, Bluetooth, display, and power. Keyboard and mouse lead. Controller navigation, Windows contrast settings, and reduced motion are supported across the primary flows.
- Enable the new Home presentation whenever Helios fills the screen: when the OS reports Xbox mode active, and full screen on the regular desktop, where Helios replaces the Windows desktop UI. A windowed Helios keeps the existing desktop presentation. Keep **Desktop** available throughout Xbox mode. Treat Windows’ mode signal, Home selection, and startup setting as distinct inputs.
- Use logical workspaces and the existing Frames switcher for multi-app work. Split-screen placement in Xbox mode has a separate hardware qualification gate. Windows documents that Xbox mode normally displays one window at a time. [Microsoft Xbox mode behavior](https://support.microsoft.com/en-us/servicing/os/windows/docs/2025/10/windows-gaming-full-screen-experience#app-behavior-in-xbox-mode)
- v1 uses user-picked drive-letter project folders, installed tools, and the existing Helios processes. Apply the theme to Helios surfaces. Workspace selection and native Home return restore the view. Start processes only through explicit launch actions, including the existing workspace **Open** action with `LaunchOnOpen` items.
- Deliver a local x64 build and a packaged verification candidate. Native Xbox-home availability depends on OS build, form factor, and package capability. The current development signing path and the production custom-capability gate are documented separately. [Xbox mode compatibility](../../xbox-mode-compatibility.md) · [Architecture and constraints](../../architecture/README.md#5-platform-constraints-open)

## Implementation sequence

### Task 1 — Route Xbox Home to Work and Play

**Files** — `src/Helios.Launcher/Dashboard.xaml`, `Dashboard.xaml.cs`, `Dashboard.Workspaces.cs`, `Dashboard.Input.cs`, `Dashboard.Preferences.cs`, `Dashboard.Palette.cs`, `Dashboard.Bar.cs`, `Dashboard.Theme.cs`, `Dashboard.Switcher.cs`, `Dashboard.Intro.cs`, `Dashboard.Library.cs`, `Dashboard.Settings.cs`. Keep activation parsing in `src/Helios.Library/LaunchRequest.cs` and single-instance handling in `src/Helios.Launcher/MainWindow.xaml.cs`.

- [ ] Run the library suite and solution build from Verification before changing the shell. Record the current native Home and Library behavior on the reference OS if a compatible device is available. Record the exact OS build and whether Windows lists Helios as a selectable Home.
- [ ] Add Work and Play navigation in the existing header. Use the existing `HomeFocus.Work` and `.Play` values, with an Xbox-only in-memory selection seeded by `UiPreferences.Home` after preferences load. Keep the desktop Home setting and the existing Settings descriptions authoritative for desktop and startup.
- [ ] Use a single `ShowXboxHome(HomeFocus view)` entry point to select and render the view. In `Dashboard`, have Home rendering use the effective Home selection for shelf ordering, workspace styling, focus, graphics choice, and switcher behavior. Re-render on the existing `MainWindow.XboxModeChanged` notification. Mode changes leave the current top-level screen in place when it is still available.
- [ ] Make native and Helios Home activations open the current session’s Home view, or the configured default on cold start. Keep Library activations on the unfiltered Games screen, including after visiting the Apps filter. Keep Details/Picker back paths and the Home menu’s Desktop escape. Activate Work from a workspace palette result before selecting it when Xbox mode is active.
- [ ] Check cold Home, warm Home, warm Library from Apps, Work → Play → Work, Desktop → Xbox mode → Desktop, and repeated Home/Library activations. Confirm default versus restored focus, Esc/controller B behavior, and click/arrow/D-pad navigation. Exercise `XboxIntegrationTests` and `UiPreferencesTests` for existing activation and settings contracts.

### Task 2 — Make projects actionable on Work

**Files** — `src/Helios.Library/Workspaces.cs`, `tests/Helios.Library.Tests/WorkspaceAndPaletteTests.cs`, `src/Helios.Launcher/Dashboard.Workspaces.cs`, `Dashboard.Coding.cs`, `Dashboard.Palette.cs`, `Dashboard.xaml`, `Windows/TerminalToolLaunch.cs`. Use `LibraryStore.ReadOrSeedWorkspaces()` and `SaveWorkspaces()` with the existing workspace JSON column and `activeWorkspace` setting.

- [ ] Add an optional `string? ProjectRoot = null` to `Workspace`. Normalize only drive-letter paths through `Path.GetFullPath`, with a 1,024-character bound and invalid paths cleared. Keep an existing workspace with a missing or invalid root. Keep the existing export schema version because the field is additive and optional. Cover old exports, round-trip persistence, relative and UNC roots, and removal of the active project. Example storage regression inside `WorkspaceTests`:

  ```csharp
  [Fact]
  public void ProjectRootSurvivesStoreAndExport()
  {
      var workspace = Workspace.Defaults[0] with { ProjectRoot = @"C:\src\hello world" };
      var store = new LibraryStore(Db);
      store.SaveWorkspaces([workspace]);
      var fromStore = Assert.Single(store.ReadWorkspaces());
      var imported = Assert.Single(WorkspaceDocument.Import(WorkspaceDocument.Export([fromStore]), [])!);
      Assert.Equal(workspace.ProjectRoot, imported.ProjectRoot);
      Assert.Empty(imported.LaunchItems);
  }
  ```

- [ ] Add **Pin project** on Work using the existing folder-picker flow. Create a workspace with the folder’s display name, its root, and an empty set of auto-launch items. If the canonical path is already pinned, select that project. Add **Change project folder** to the workspace menu. Keep the pinned section in workspace order. On save, serialize workspace snapshot writes in submission order so rapid pin/edit/delete operations cannot leave an older snapshot on disk. Selecting a project uses the existing active-workspace restore path.
- [ ] Add **Open folder**, **Open terminal here**, **Open [coding app]**, and **Run coding tool here** actions to the selected project. Reuse `GameLaunch.Open` for Explorer. Start a console with `ProcessStartInfo.WorkingDirectory` set to the project root and `UseShellExecute = false`; use the system Windows PowerShell executable with `-NoLogo` as the available baseline. Extend `TerminalToolLaunch.Open(string command, string? workingDirectory = null)` so project CLI actions reuse allow-listed tools from existing discovery. Pass the directory as process metadata. Keep it out of shell arguments and command strings. Check the directory on explicit action and show **Change project folder** if it is unavailable.
- [ ] Reuse `OpenCodingAppAsync()` for the configured desktop app. Prefer activating a known existing window only where a reliable app identity is available. Offer **Open project in [app]** only after verifying that app’s supported project handoff against the installed version, including a real folder opening. For T3 Code and other packaged apps, the general app action and the project-root terminal actions cover the v1 workflow even when project handoff is unavailable. Use the existing unavailable-app message and Apps settings entry.
- [ ] Include project names and folder names in the existing in-memory `workspace:<id>` palette items. Project selection from a result uses the same pinned-project action as Work. Check spaces and Unicode in paths, missing folders, moved projects, no coding app, default T3 Code, a different configured app, stale CLI discovery, and two projects with the same display name. Verify the actual terminal working directory and that no project opens a process just by selecting it or returning Home.

### Task 3 — Make Play prefer the running or last played game

**Files** — `src/Helios.Library/LibraryViews.cs`, `tests/Helios.Library.Tests/LibraryViewsTests.cs`, `src/Helios.Launcher/Dashboard.Library.cs`, `Dashboard.Overlay.cs`, `Dashboard.xaml`, `Dashboard.xaml.cs`, `Windows/TaskWindows.cs` if a targeted lookup is needed.

- [ ] Add `LibraryViews.RecentGame(IEnumerable<GameEntry> entries) -> GameEntry?`. Select available games with `LastLaunch` set, descending by launch time and then ordinal `Id` to break ties. Cover an empty library, no launch history, an unavailable newer game, and a newer app with a `LastLaunch`. Keep the shelf and favorites sorting independent from this choice.
- [ ] Render the Play primary action from the current `GameSession` only when a live, attributable game window exists. Reuse existing tracked process and window identity, including a verified manual child process. A fullscreen foreground heuristic alone is insufficient to identify a specific title. Use `TaskWindows.List` when Play becomes visible or session identity changes, or a targeted PID lookup if the general switcher limit would exclude the game. Keep that work out of the game foreground path. Refresh the Play card when the tracked session ends or the library updates.
- [ ] On **Resume**, check the handle, owning process, and session again, then call `TaskWindows.Activate`. If the window has closed, show **Game window is unavailable** and refresh the card. If the live window still exists but Windows denies activation, show **Switch apps** as the next action and use the existing window switcher. Resume makes a foreground request only. **Play again** uses `LaunchAsync`, and **Browse games** opens the unfiltered Games view. Use the existing game shelf below the primary action at both compact and wide widths.
- [ ] Check a first run with no games, a last played game, removal of an unavailable title, a running manual title with a child process, Steam, and a packaged title where installed. Verify that Play → Work → Play → Resume brings back the same game process, with no second launch. Quit that game, check that the card updates, and test a window closing between render and click. Include Steam’s overlay and Game Bar Home and Library in the on-device run.

### Task 4 — Apply a cohesive native shell treatment

**Files** — `src/Helios.Launcher/Dashboard.xaml`, `Dashboard.Bar.cs`, `Dashboard.Theme.cs`, `Dashboard.Graphics.cs`, `Dashboard.Input.cs`, `App.xaml`, and `Helios.Launcher.csproj`. Add `src/Helios.Launcher/Assets/WorkWallpaper.jpg` as packaged content. Use `src/Helios.Library/UiPreferences.cs` and `tests/Helios.Library.Tests/UiPreferencesTests.cs` for the wallpaper accent preference.

- [ ] Build an edge-to-edge Work background with a compact top bar, a high-contrast project area, and a bottom dock for Search, Coding, Explorer, and Switch apps. The same bar and dock frame Play. The bar carries the selected view and workspace, clock, and available media/status actions. Use the current palette, Home menu, coding, Explorer, and switcher handlers. At narrow widths, collapse status details before hiding any primary action.
- [ ] Package original Helios artwork and use it as the Work wallpaper within Xbox mode for the default game-art backdrop. On Play continue using the selected game art where available. Solid and user-selected picture backgrounds follow the saved theme. Derive a reusable accent with `ArtworkColors.PaletteAsync` once per enabled wallpaper change. Use a generation check to discard stale results, preserve the saved manual accent by default, and fall back to that accent if decoding fails or the derived colors cannot maintain contrast. Add the option to Appearance, defaulting off for old preferences and new installs.
- [ ] Use a single set of shell resources for Work, Play, palette, and the quick-controls panel. Use WinUI theme resources in Windows contrast themes, retain visible focus, and use existing composition motion only when the lifecycle permits and Windows animation effects are enabled. Cancel pending wallpaper work on close and guard render results on mode changes. Hidden views release graphics resources through the existing lifecycle.
- [ ] Inspect Work and Play at wide and compact sizes, 100% and 150% scaling, light and dark wallpapers, Windows contrast theme, and animations off. Check 4.5:1 contrast for normal-sized text and 3:1 for focus indicators and control boundaries against adjacent colors. Confirm mouse, keyboard, and controller paths reach every dock action and return focus to the invoker. Verify the desktop Home still follows its saved appearance.

### Task 5 — Add quick controls and prove lifecycle behavior

**Files** — `src/Helios.Launcher/Dashboard.xaml`, `Dashboard.HomeMenu.cs`, `Dashboard.Bar.cs`, `Dashboard.Input.cs`, `Dashboard.Palette.cs`, `Dashboard.Preferences.cs`, `Dashboard.Lifecycle.cs`, `Dashboard.Bluetooth.cs`, `Dashboard.Hdr.cs`, `Dashboard.Power.cs`; `tests/Helios.Library.Tests/SessionTests.cs` for existing policy coverage.

- [ ] Add **Quick controls** in the status bar and palette. Follow the existing Home menu’s single-dialog pattern. Provide **Audio output** through Windows Sound settings, **Bluetooth** through `OpenSettingsPage(SettingsPage.Bluetooth)`, **Display and HDR** through the existing Display page, and **Power** through `OpenPowerMenu(fromClose: false)`. Close the panel before handing off to another dialog or settings view. Keep the media pill on its existing activity path. If an OS settings surface cannot open, the existing handoff status should explain the failure and leave the user in Helios.
- [ ] Keep quick controls in the full Home experience. Verify the existing in-game overlay stays small and its Resume, Home, Library, and switcher paths still work. Route Escape/controller B through the existing topmost-surface dismissal order, then restore focus to the invoking control.
- [ ] Wire new rendering and optional reads into `Dashboard.Lifecycle.cs`. Apply `ResourcePolicy.For(SessionState.Game)` to suspend decorations, release GPU surfaces, and pause discovery and plugin calls while a game has foreground. Render the quick-controls action list from existing state. Keep Bluetooth discovery bounded and owned by the Bluetooth page. Drive the new views from navigation, input, and existing state-change events.
- [ ] Verify first focus, Escape/B dismissal, immediate reopen, repeated inputs while a handoff is in progress, and power confirmation. Run `SessionLifecycleTests`. On-device, verify foreground transitions during Play → game → overlay → Home, sleep/resume, and controller reconnect. Use the lifecycle and performance checks below to confirm that the new surfaces stop work during gameplay.

### Task 6 — Qualify the package on real Xbox mode

**Files** — Update `README.md`, `docs/xbox-mode-compatibility.md`, and `docs/performance/README.md` with the delivered navigation, commands, and candidate-specific evidence. Reuse `scripts/Build-Native.ps1`, `scripts/Install-Helios.ps1`, and the separately packaged Game Bar widget when applicable.

- [ ] Run the local build and test commands below. Build the signed development MSIX with the existing preview instructions, and build the optional widget separately for its test row. Record source SHA, MSIX version and hash, OS build, form factor, and GPU for each native run.
- [ ] From a supported physical Windows 11 system, select Helios as Home through Windows Settings when available. Start Xbox mode from Windows, test warm and cold Game Bar Home and Library, and test restart/sign-in with startup enabled where exposed. Check Desktop escape, existing recovery from a closed or crashed Home, keyboard/mouse plus controller, project terminal and coding app handoff, and Steam/manual/packaged game launch and resume. Restore the original Windows Home and startup settings after testing. Test the fallback path separately on a system without the picker.
- [ ] Run the repository’s PresentMon and WPR procedure on the same hardware and game settings. Compare native Xbox Home and the Helios candidate under the same startup conditions, and compare the candidate against the pre-change Helios build to isolate the reskin. Record all three 120-second runs per configuration and the 60-second CPU/GPU sample. The existing targets are background CPU below 0.1%, no hidden Helios GPU rendering, average FPS regression under 1%, 1% low regression under 2%, palette results under 100 ms, and loaded-workspace return under 250 ms. Include relevant Helios/Core activity and the exact measurement method. [Performance test procedure](../../performance/README.md)
- [ ] Record local build/test, installed package, native Xbox-mode integration, and game-performance results with the evidence for each. If Windows exposes Xbox mode but has no compatible Home picker, record that limitation and exercise the regular desktop fallback. Leave native Home, startup optimizations, exclusive-fullscreen overlay, and multi-window tiling claims bounded to the configurations that actually passed.

## Verification commands

Run from the repository root in PowerShell. Use focused test filters while developing and the full suite before packaging. The plugin suite runs against a built Rust core.

```powershell
rtk dotnet test tests/Helios.Library.Tests/Helios.Library.Tests.csproj -c Release -p:Platform=x64
rtk proxy powershell -NoProfile -File scripts/Build-Native.ps1 -Check
rtk dotnet build Helios.slnx -c Release -p:Platform=x64
rtk dotnet test tests/Helios.Plugin.Tests/Helios.Plugin.Tests.csproj -c Release
rtk proxy powershell -NoProfile -File tests/Install-Helios.Tests.ps1
rtk dotnet build src/Helios.Launcher/Helios.Launcher.csproj -c Release -p:Platform=x64 -p:SelfContained=true -p:WindowsAppSDKSelfContained=true -p:GenerateAppxPackageOnBuild=true -p:AppxBundle=Never -p:UapAppxPackageBuildMode=SideloadOnly -p:AppxSymbolPackageEnabled=false
```

Use the existing `HELIOS_INSPECT` path for off-screen inspection and UI Automation while iterating. Record actual Xbox mode and Game Bar runs separately. [Build and inspection instructions](../../../README.md#build)

## Implementation verification

- The Windows x64 solution built with zero warnings and errors. The library suite passed 266 tests, the plugin client passed 10 tests against the locally built Core and Focus plugin, and the installer argument checks passed. A terminal launch probe ran the actual project launcher code and verified the exact working directory for a path containing spaces and Unicode.
- The signed x64 development packages are version `0.4.0.0`. The launcher package includes the wallpaper, Core, and Focus plugin. Launcher SHA-256 `d9fbdec5fbfd4199ae2a091dedfe4a864629f7a18250dee9bec54e21a17bd728`. Widget SHA-256 `fe6d349be322b04e42a92e31f0f6207c4d3d84a8112fbda231769e523dfe66ad`.
- On Windows build `26300.10075` with Radeon 890M graphics, a temporary development identity reached the desktop Home after the optional high-contrast subscription was guarded. A separate presentation fixture displayed the new Work and Play views with Xbox mode inactive. UI Automation verified the pinned workspace, wallpaper rendering, palette project results, opening and reopening Quick controls, Play → Games routing, and Resume returning the same manual fixture process to the foreground.
- Windows declined the mode request for the temporary identity with `0x80004004`. The system shortcut test required a foreground window and returned without sending the shortcut. The original Home selection and startup setting were restored. Native Home and Library activation, reboot sign-in, controller hardware, and gameplay frame-time qualification still need an interactive Xbox-mode run.

### Work wallpaper prompt for built-in ImageGen

> Original wallpaper bitmap for the Helios Windows desktop shell, wide landscape 16:9. A realistic cinematic landscape photograph of a solitary alpine observatory on a basalt ridge at blue hour, seen from across a valley, with distorted ice reflections and a warm amber horizon. Deep ink navy and smoky teal on the left with very low-detail mist suitable for overlaying readable text, observatory and warm light concentrated on the right third, a clear dramatic silhouette and subtle grain. Polished desktop wallpaper, crisp natural detail, restrained atmosphere. Edge-to-edge, no UI, lettering, branding, borders, people, lens flares or stars. Match calm editorial photography, original scene.

## Later milestones

Once the native v1 flow and gameplay budget pass, consider saved per-project window layouts, deeper project handoff for individual coding apps, local Git and agent activity, and configurable bar placement. Test Xbox-mode tiling on target builds before including it in a default setup. Ryoku’s showroom is the visual reference for the wallpaper-led shell and compact controls. [Ryoku Showroom](https://ryoku.dev/showroom)
