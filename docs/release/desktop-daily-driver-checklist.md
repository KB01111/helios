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

- [ ] With Desktop Alt+Tab on, open three real apps. A quick Alt+Tab switches to the previous window immediately.
      Hold Alt and cycle with Tab and Shift+Tab on the active display, then select with Alt-up and Enter in separate
      attempts. Esc keeps the starting app focused. A fresh chord reopens immediately. Close a highlighted window
      and switch to a minimized window. With only one app or the setting off, Windows handles the chord.
- [ ] Repeat with the hub open, then close it during a held Desktop gesture. Enter and leave Gaming/Xbox mode.
      Only WinUI handles the chord in Gaming. Windows handles it in a preview window and in other GPUI views.
- [ ] Alt+Space opens Quick Access; choosing **Code** places the editor left, the browser top-right and the AI bottom-right.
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

- [ ] High contrast (Aquatic and Night sky), larger text, reduced motion and transparency effects off. Check the dock,
      Quick Access and Desktop Alt+Tab. Compare before and after at the same DPI and wallpaper.
- [ ] Mixed DPI: two displays at 100 % and 150 %; the bar, the island and the dock line up on each.
- [ ] Idle, 60 s, island on versus off (`Measure-ShellIdle.ps1` for the shell; `Get-Process` CPU time for `pixelperch`):
      no new recurring cost, no frames while hidden.
- [ ] A full-screen game, if the machine allows it: the island hides, the game's frame rate is unchanged, and the
      desktop is back after quitting it. Record what Alt+Space and Alt+Tab do over the game.
