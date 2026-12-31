# Native integrations: PixelPerch and WinRust

Helios remains the productivity desktop and the existing WinUI hub remains available on demand. The integration does not install a second shell, replace Explorer as the Windows shell, or turn off Windows security features.

## Ownership boundary

| Owner | Responsibility |
| --- | --- |
| Helios GPUI | Workspaces, application inventory, tiling, Quick Access, AI, controls and fallback dock |
| Helios Guard | The only owner of Explorer taskbar visibility, AppBar/work-area reservation and recovery |
| [Smooth](smooth.md) | Floating islands, Home, Start, quick settings and Alt+Tab |
| Vendored PixelPerch | Top indicator for volume, screen brightness and notifications |
| Windows | Explorer fallback, secure desktop, system dialogs, permissions and indexed search |
| WinRust | Selected reviewed window-list rules and integration ideas; optionally a user-selected standalone file manager |

The [hosted Smooth build](smooth.md) leaves Explorer visibility and recovery to Helios Guard. The previous PixelPerch dock preview has been retired. An older profile cannot activate it. Helios leaves separately installed copies under the user's control.

## WinRust reuse and boundaries

Source reference: [HuhDept/WinRust at `add12935f1c4b4f7d405cd7da0ca944e11c37f74`](https://github.com/HuhDept/WinRust/tree/add12935f1c4b4f7d405cd7da0ca944e11c37f74), version 0.8.9, MIT OR Apache-2.0. The distributed notice for the adapted window-list rules is `HeliosDesktop/WinRust-LICENSE.txt` (MIT choice). PixelPerch's original MIT notice remains included.

- `common/src/window_list.rs`: distinguish explicitly listed or ordinary app-frame windows without titles from helper windows, and owned application windows from dialogs. Keep Helios-specific eligibility (cloaking, parking, shell and own PID), focus and stale-handle protections.
- `common/src/search/mod.rs`: prioritize relevant file names before trimming results. Helios uses a bounded batch of at most 64 items from Windows Search in the user's profile, with its own scorer and recency tie-breaks. No connection to the `rs-search` service, volume access, raw NTFS scan, system task, or change of Windows Search service settings.
- `plugins/rust-explorer`: the standalone file manager is a separate application. Only an explicitly user-selected local executable may be launched, with the folder passed as an argument. Keep Explorer and the Helios Files panel available. Do not fetch or run the upstream installer or register file associations.
- `plugins/rust-settings`: Control Center shows a read-only active display-source snapshot (resolution and nominal refresh, not measured FPS or a physical monitor count) on opening, with an explicit **Advanced display settings** link. Cloned displays may share one desktop source. No recurring polling or display-setting writes.
- `vendor/rust-glass` remains a reference, not a dependency of this build. A separate wgpu renderer/event loop would add another GPU surface and resource cost. Smooth draws the islands and panels in its own process. Any future isolated graphics experiment must measure frametimes/latency and respect reduced motion, high contrast, DPI and hidden-window draw budgets first.

## Verification on installed Windows (not implied by unit tests or CI)

Use a disposable Windows 11 x64 VM or approved test PC with a standard-user Desktop MSIX of the exact PR commit. Keep a working Windows recovery route.

1. Start the full-screen desktop. Confirm one Smooth bar and a quiet top edge until a volume, brightness or notification event. Verify workspaces, Quick Access, app switching and return focus.
2. Switch modes, enter a window, open the editor, temporarily show the Windows taskbar and return. Verify the classic controls and the return to Smooth. Close the hosted Smooth process and confirm Helios restores its controls. Check that Helios Guard alone restores the taskbar and work area. Check restart, hot-plug and mixed DPI.
3. Test a genuine untitled app window, an owned window that explicitly requests a taskbar button, a dialog, and a non-activatable utility overlay. Dock, Alt+Tab and preflight must agree, using a clear label for titleless real apps. Check minimized, cloaked, parked and recreated HWNDs.
4. Search the user's profile for an exact filename among many more recent similar names; compare the first eight results and response time. With Windows Search disabled/unavailable, fail gracefully (do not change the service). Check a non-admin account cannot discover other users' files through this integration.
5. In Files, keep the default Explorer route, explicitly choose a trusted standalone `rust-explorer.exe` with **Choose WinRust…** only if available, use **Open in WinRust** on a directory with spaces and non-ASCII text, forget the choice, then test a missing/non-executable target. No associations, installer or elevation changes.
6. Compare the display information with Windows Settings. Open advanced display settings explicitly; verify closing Control Center leaves no background refresh loop. Test at least two active display modes.
7. On real hardware compare Smooth bar motion, mouse hit testing, click-to-focus, reduced motion/high contrast, hidden draw counts, memory and frame times against GPUI. No claim of better FPS or lower memory without a matched measurement.
