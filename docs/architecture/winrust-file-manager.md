# Optional WinRust file manager

Helios Files continues to use the current embedded browser, Windows Search, and the existing Open in File Explorer action by default. WinRust is a separate, optional user-installed application; Helios does not install it or change the Windows shell or folder associations.

1. Install or build only the standalone `rust-explorer-app` from the official [WinRust repository](https://github.com/HuhDept/WinRust), if you trust it. Avoid installing its full shell, topbar, and privileged search service just to use this feature.
2. In Helios **Files**, select **Choose WinRust…** and choose the trusted `rust-explorer.exe` itself. Selection stores the canonical executable path; it does not run it. Helios does not verify the publisher or download a binary.
3. Browse to a folder, then select **Open in WinRust**. The chosen executable receives one literal absolute directory argument using direct process launch, not a command interpreter. Helios does not request elevation; the process inherits the launching user's token. If unavailable, the panel reports the error and **Open in File Explorer** remains available.
4. **Change WinRust…** selects another executable; **Forget** removes the separate per-user `winrust-file-manager.txt` preference. No WinRust files or settings are removed.

The executable is explicitly selected, must be named `rust-explorer.exe` (case-insensitive), resolve to a local drive path and a regular file, and is revalidated at each explicit handoff. UNC and device executable paths are rejected; normal local and UNC directories may be passed as the single folder argument. The application is never located through `PATH`, run automatically on startup, or invoked with its desktop/shell flags. A user-configured executable is not a security sandbox: only choose an executable you trust.

The integration uses the positional directory launch contract from [WinRust `rust-explorer` main.rs at `add1293`](https://github.com/HuhDept/WinRust/blob/add12935f1c4b4f7d405cd7da0ca944e11c37f74/plugins/rust-explorer/src/main.rs). No upstream source or binary is copied for this handoff. Windows Search is retained: WinRust's optional MFT index uses a privileged service, outside this integration's standard-user boundary.

Acceptance (installed Windows 11 standard user, isolated test directory with spaces and non-ASCII names): choose the standalone file manager and reopen Files, open the exact selected folder, change/forget the executable, remove or move the executable and verify an unavailable notice without launching another program, and verify Explorer keeps working throughout. The source tests inspect argument vectors and saved preferences without running the fixtures; an interactive Windows acceptance run is still required.
