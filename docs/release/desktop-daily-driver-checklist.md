# Desktop daily driver: manual checklist

For an approved, isolated Windows 11 x64 session (a VM or test PC, never someone's working PC). It is the interactive half
of the `hub-closed-workflow`, `takeover-live` and `accessibility` gates in [`acceptance-gates.json`](acceptance-gates.json);
CI, mocks and `--windowed` runs do not count for them. Record each line as PASS, FAIL or BLOCKED in
`acceptance-matrix.json` with the steps, the environment (OS build, GPU, displays) and an artifact (log, screenshot or a
short recording).

On a development PC, `scripts/Test-PixelPerchSmoke.ps1` covers part of section 2 (windowed, not installed); it is not a
substitute for the lines below.

**Setup.** Install the *Desktop* preview MSIX of the exact SHA under test (`build-info.json` has its SHA-256) as a
standard user. Do not set `HELIOS_SHELL_ISLAND=preview`: the real `pixelperch.exe` must run. Note `Get-AppxPackage
KB01111.HeliosLauncher` (version) and the file hashes. Close the WinUI hub. A checked line is only PASS if the Windows
taskbar and work area were looked at, not only the log.

## 1. Hub closed

- [ ] Open **Files** from the desktop and from **Shift+F10** with places hidden. Check Desktop, Documents and
      Downloads against the user's configured folders. Open a nested folder, filter by name, copy the selected
      path with **Ctrl+C** and with the context menu, then open a file. Verify **F5**, **Backspace**, **Esc**,
      keyboard focus after Quick Access, and the partial-list notice and Explorer link in a folder with over 200 entries.
- [ ] With several windows open, including two from one app, use **Open windows** to restore a minimized one.
      Close a window while the list is open and verify the highlighted target never silently changes. Check
      File Explorer, Task Manager and Search, then mute and switch audio devices and check the bar and volume OSD.
- [ ] From a window, enable taskbar replacement in the Helios menu. Confirm Windows keeps its taskbar until
      full screen. Press **F11**, check **Show Windows taskbar temporarily**, then **Bring back the Windows taskbar**.
      Confirm the actual work area and tray are restored while Helios stays open. Repeat with the guard unavailable
      and verify Helios never reports an active replacement. Re-enable replacement for recovery checks.
- [ ] With Desktop Alt+Tab on, open three real apps. A quick Alt+Tab switches to the previous window immediately.
      Hold Alt and cycle with Tab and Shift+Tab on the active display, then select with Alt-up and Enter in separate
      attempts. Esc keeps the starting app focused. A fresh chord reopens immediately. Close a highlighted window
      and switch to a minimized window. With only one app or the setting off, Windows handles the chord.
- [ ] Repeat with the hub open, then close it during a held Desktop gesture. Enter and leave Gaming/Xbox mode.
      Only WinUI handles the chord in Gaming. Windows handles it in a preview window and in other GPUI views.
- [ ] Alt+Space opens Quick Access; choosing **Code** places the editor left, the browser top-right and the AI bottom-right.
- [ ] In Quick Access, type a file query, quickly change it and retype the original, then close and reopen while a search is pending. Old file choices must not return before the current lookup. Disable a test plugin, reopen, and check its old commands are absent.
- [ ] With Helios Win-key shortcuts enabled, hold both physical Win keys, release either first, and try a dock digit while the other is held. None of these should open Apps or invoke a Helios shortcut; after both keys are up, a fresh lone Win tap and ordinary Windows shortcuts must work.
- [ ] Open three real apps; switch workspace; close one: the rest are placed again.
- [ ] Drag a window: the drop marker matches where it lands, and the window moves only on release.

## 2. The island

For each row: top bar and clock, Quick Access, no extra `pixelperch.exe` left (`Get-Process pixelperch`), and no key taken
(Alt+Space, Ctrl+Space and the Ctrl+Alt+Win chords still reach Helios).

- [ ] Island on; island off (clock is back at once); off and on in quick succession (one island, no strays).
- [ ] Island process killed with `Stop-Process -Force` (clock, restart, island back); killed on every restart until the
      shell gives up (clock stays, the notice line says why, hiding and showing the island tries again).
- [ ] `pixelperch.exe` that never shows its island (`HELIOS_PIXELPERCH=<path>` to any program that keeps running
      without a window): the clock stays while it is tried three times, then the notice appears; no process is left
      after Return to Windows.
- [ ] `PixelPerch\config.toml` in Helios's data folder with `[search] key = "alt+space"`: Alt+Space still opens Helios,
      and the file is unchanged. Edit it while running and save: still Helios's.

## 3. Getting back

- [ ] **Return to Windows** (menu and Ctrl+Alt+Shift+W), with the hub and Helios Recovery separately: the real Windows
      taskbar is visible within 5 s and a window can be maximised without a gap.
- [ ] Kill `helios-gpui-shell.exe`: taskbar back within 5 s, and no `pixelperch.exe` left.
- [ ] Restart Explorer (`Stop-Process -Name explorer -Force`) with Helios running, then Return to Windows.

## 4. Environment

- [ ] Separately, open the WinUI hub and tile ordinary test windows, minimize/restore, float, retile and stop tiling; check original placement is restored. Press an app-targeted shortcut during rapid focus changes; a stale queued target must not close or move a different app. Use disposable test windows only, then close the hub.
- [ ] High contrast (Aquatic and Night sky), larger text, reduced motion and transparency effects off. Check the dock,
      Quick Access and Desktop Alt+Tab. Compare before and after at the same DPI and wallpaper.
      With Windows Settings in front, press Alt+Space and type a query. Check for **Esc Clear**. Press Escape once
      and verify the query clears, Quick Access stays open and the hint changes to **Esc Close**. Press Escape
      again and verify focus returns to the same Settings window.
- [ ] Mixed DPI: two displays at 100 % and 150 %; the bar, the island and the dock line up on each.
- [ ] Idle, 60 s, island on versus off (`Measure-ShellIdle.ps1` for the shell; `Get-Process` CPU time for `pixelperch`):
      no new recurring cost, no frames while hidden.
- [ ] Make the widget canvas too small for the telemetry and media cards without disabling them, then resize it so they return. Compare sleeping sampler/progress work while unmounted, the resumed CPU graph and the media progress display. Collapse, enter the editor and pause playback; no duplicate periodic work after rapid show/hide.
- [ ] With a controlled test AI worker (no real private data or paid provider), let an approval card be replaced while its old button is pressed; a stale Allow/Deny must not resolve the replacement. While the first start acknowledgement is pending, type a second draft and attempt to send it; confirm the unsent text remains.
- [ ] A full-screen game, if the machine allows it: the island hides, the game's frame rate is unchanged, and the
      desktop is back after quitting it. Record what Alt+Space and Alt+Tab do over the game.
