# Native integrations: PixelPerch and WinRust

Helios remains the productivity desktop and the existing WinUI hub remains available on demand. The integration does not install a second shell, replace Explorer as the Windows shell, or turn off Windows security features.

## Ownership boundary

| Owner | Responsibility |
| --- | --- |
| Helios GPUI | Workspaces, application inventory, tiling, Quick Access, AI, controls and fallback dock |
| Helios Guard | The only owner of Explorer taskbar visibility, AppBar/work-area reservation and recovery |
| Vendored PixelPerch | The island, and an explicitly opted-in, supervised native dock presentation surface |
| Windows | Explorer fallback, secure desktop, system dialogs, permissions and indexed search |
| WinRust | Selected reviewed window-list rules and integration ideas; optionally a user-selected standalone file manager |

Never enable a competing taskbar owner. The native dock is a preview, not a second shell. It must not acquire Explorer taskbar ownership, reserve screen space, install its own notification tray host or global shortcut owner, or change the user's standalone PixelPerch configuration. GPUI remains the default and fallback when prerequisites are missing or the supervised dock stops. The native surface has its own app presentation; it must not silently overwrite Helios's pinned app/workspace state.

Close separately running PixelPerch before trying this backend; Helios will not stop or change that process. In the Helios menu select **Use PixelPerch native dock (Preview)**. It is eligible only in full-screen Work mode with the island enabled, confirmed guard takeover and the compatible primary-display stage (top bar above with the Helios menu, so not Kairos; bottom Islands dock; no stage margin; not editing). The compact Helios launcher/workspace controls remain below the top bar; the native surface renders, selects and minimizes existing running app windows. Other-workspace parked windows are excluded; a native-only periodic reconciliation updates the list and detects changed HWND owners. Native focus and minimize actions retain the selected top-level window PID/TID and recheck both that identity and current eligibility, including the parking marker, at commit. New-app launches, close buttons, native pin editing and synchronized Helios pin order are not part of this preview. Use Helios All Apps, Quick Access, and its own app shortcuts for launching. PixelPerch is supervised in a kill-on-close job; until app launches are routed through a verified out-of-job broker, the dock must not start new application processes that could be terminated with it. **Use Helios GPUI dock** restores the original presentation, and switching off/on retries a failed native session. The embedded host uses a fresh PID/HWND readiness marker, checks the supervised window and falls back on a lost window/process; intentionally hidden full-screen surfaces are not treated as crashed. Display reconfiguration permits a bounded one-second readiness gap and accepts only a freshly validated child HWND. A terminal crash or failed paint restores the fallback; a synchronous native start failure immediately attempts the ordinary island once and reports if neither can start. A clean, long-running user Quit stays off until explicitly retried. The guard remains responsible for Explorer peek and recovery.


## WinRust reuse and boundaries

Source reference: [HuhDept/WinRust at `add12935f1c4b4f7d405cd7da0ca944e11c37f74`](https://github.com/HuhDept/WinRust/tree/add12935f1c4b4f7d405cd7da0ca944e11c37f74), version 0.8.9, MIT OR Apache-2.0. The distributed notice for the adapted window-list rules is `HeliosDesktop/WinRust-LICENSE.txt` (MIT choice). PixelPerch's original MIT notice remains included.

- `common/src/window_list.rs`: distinguish explicitly listed or ordinary app-frame windows without titles from helper windows, and owned application windows from dialogs. Keep Helios-specific eligibility (cloaking, parking, shell and own PID), focus and stale-handle protections.
- `common/src/search/mod.rs`: prioritize relevant file names before trimming results. Helios uses a bounded batch of at most 64 items from Windows Search in the user's profile, with its own scorer and recency tie-breaks. No connection to the `rs-search` service, volume access, raw NTFS scan, system task, or change of Windows Search service settings.
- `plugins/rust-explorer`: the standalone file manager is a separate application. Only an explicitly user-selected local executable may be launched, with the folder passed as an argument. Keep Explorer and the Helios Files panel available. Do not fetch or run the upstream installer or register file associations.
- `plugins/rust-settings`: Control Center shows a read-only active display-source snapshot (resolution and nominal refresh, not measured FPS or a physical monitor count) on opening, with an explicit **Advanced display settings** link. Cloned displays may share one desktop source. No recurring polling or display-setting writes.
- `vendor/rust-glass` remains a reference, not a dependency of this build. A separate wgpu renderer/event loop would add another GPU surface and resource cost. The PixelPerch native dock provides the visual change without replacing GPUI/WinUI. Any future isolated graphics experiment must measure frametimes/latency and respect reduced motion, high contrast, DPI and hidden-window draw budgets first.

## Verification on installed Windows (not implied by unit tests or CI)

Use a disposable Windows 11 x64 VM or approved test PC with a standard-user Desktop MSIX of the exact PR commit. Keep a working Windows recovery route.

1. Start GPUI by default, select the native dock, confirm the normal island and only one app dock are visible; no automatic installation or privileged prompts. Verify workspaces, Quick Access, app switching and return-focus remain accessible.
2. Switch mode, enter a window, open the editor, temporarily show the Windows taskbar and return. Native presentation must stop/hide appropriately, with the correct Windows/GPUI fallback. Use Helios All Apps to launch ordinary test applications; toggling the dock must leave their independent process/window alive. Kill the supervised process; repeat with its readiness marker missing or stale, or HWND belonging to another PID. Ensure Guard alone restores taskbar/work area and no extra bar/tray/window remains. Check restart, hot-plug and mixed DPI, including unsupported dock orientations.
3. Test a genuine untitled app window, an owned window that explicitly requests a taskbar button, a dialog, and a non-activatable utility overlay. Dock, Alt+Tab and preflight must agree, using a clear label for titleless real apps. Check minimized, cloaked, parked and recreated HWNDs.
4. Search the user's profile for an exact filename among many more recent similar names; compare the first eight results and response time. With Windows Search disabled/unavailable, fail gracefully (do not change the service). Check a non-admin account cannot discover other users' files through this integration.
5. In Files, keep the default Explorer route, explicitly choose a trusted standalone `rust-explorer.exe` with **Choose WinRust…** only if available, use **Open in WinRust** on a directory with spaces and non-ASCII text, forget the choice, then test a missing/non-executable target. No associations, installer or elevation changes.
6. Compare the display information with Windows Settings. Open advanced display settings explicitly; verify closing Control Center leaves no background refresh loop. Test at least two active display modes.
7. On real hardware compare native dock motion, mouse hit testing, click-to-focus, reduced motion/high contrast, hidden draw counts, memory and frame times against GPUI. No claim of better FPS or lower memory without a matched measurement.
