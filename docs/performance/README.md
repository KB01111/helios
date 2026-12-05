# Performance

Performance is a design constraint, not a later pass. This page lists the targets, what the code does to meet them, how to measure, and what has actually been measured. **None of the targets below has been measured on reference hardware yet.** Numbers in the last section are development-machine observations, not benchmarks.

## Targets

| Metric | Target |
| --- | --- |
| Background CPU, Helios in the background | Below 0.1 % average |
| Hidden GPU rendering | None |
| Command palette, shortcut to results | Under 100 ms |
| Return to a loaded workspace | Under 250 ms |
| Visible input response | Under 16 ms where practical |
| Average game FPS regression | Under 1 % |
| Game 1 % low regression | Under 2 % |
| Disabled plugin execution | None |
| Non-essential background networking during games | None |

## How the design meets them

- **One lifecycle, one policy.** `SessionLifecycleManager` turns foreground, overlay, sleep and recovery into a state, and `ResourcePolicy` says what may run. In `Game`: no ambient animation, GPU surfaces and caches released, no discovery, no plugin calls, no background network, no clock, EcoQoS and below-normal priority for Helios and for Helios Core. In `Productivity`: the same, except plugins may run (bar widgets for work apps).
- **No polling where Windows has events.** Media uses session events. Xbox mode uses the change notification. Plugin widgets render only while visible, at most as often as they ask (never under 250 ms), and stop the moment Helios loses the foreground.
- **Idle costs nothing.** Helios Core does not start with Helios. Once running, it waits on the pipe with no timers; the Wasmtime epoch thread parks unless a plugin call is running; Core exits after 120 s without a client and with the shell.
- **The compositor animates.** Palette, island and widget transitions use the existing `Motion` springs on the compositor, so they cost no UI-thread time per frame and follow the display's refresh rate without a frame cap.
- **Bounded work.** The palette's providers run concurrently with a 150 ms deadline each; path search reads one folder, at most 200 entries. Plugin calls carry fuel and time budgets.
- **Shell Work and Play** (Xbox mode or full screen). Project tiles use the in-memory workspace catalog. Opening a project action checks only its chosen folder. Play resolves a game window while Helios is visible. The optional wallpaper accent samples the current image off the UI thread, caches its palette, and cancels outstanding sampling when Helios loses the foreground. Entering a game suspends backdrop rendering and the clock through the session lifecycle.
- **GPUI desktop.** The coalesced window-event handler checks whether the desktop is covered before enumerating windows for the dock. A foreground or visibility change refreshes the dock when the desktop comes back. The System widget skips counter reads while covered.

Verified by tests: state transitions and policies (`SessionLifecycleTests`), plugin interruption within its budget (`runaway_plugin_is_interrupted_and_recovers`), slow palette providers being dropped (`SlowAndBrokenProvidersAreDropped`), Core idle exit (`exits_when_idle_and_refuses_a_second_server`), and Core shutting down with the shell (`ShutsTheBackendDownWithTheShell`).

## Method

Use the same PC, Windows build, display mode, power plan and game settings for every configuration, and record them.

Configurations:

1. Traditional Windows desktop, no Helios.
2. Native Microsoft Xbox home after an optimized restart.
3. Helios as home after an optimized restart.
4. Helios with Helios Core running and Helios Focus active in the bar.
5. Helios after returning from the traditional desktop (Win+F11), without a restart.
6. GPUI desktop started at sign-in, with the launcher closed. Repeat with the launcher open and a Focus session active. Cover GPUI with a borderless or maximized game on the same monitor, then return to the desktop and verify the dock catches up.

Per configuration:

- **Game frame times**: PresentMon (`PresentMon --process_name <game>.exe --output_file run.csv --timed 120`), three runs of a fixed benchmark scene; report average FPS, 1 % low and 99th-percentile frame time.
- **Background cost**: Windows Performance Recorder with the CPU and GPU profiles (`wpr -start CPU -start GPU -filemode`, 60 s, `wpr -stop helios.etl`). In Windows Performance Analyzer, filter CPU Usage (Sampled) and GPU Utilization to `helios-gpui-shell.exe`, `Helios.Launcher.exe`, and `helios-core.exe`. Record each process and its share of total system capacity, then compare the sum to the CPU target. Capture Helios presents separately from game presents to check the hidden-rendering target.
- **Process count and memory**: Record presence and private bytes for all three Helios processes at idle Home, during the game, and after returning.
- **Startup**: `activation.log` records `windowMs` (process start to window) and `LibraryReady`; for cold start after a restart use the WPR boot trace (`wpr -boottrace -addboot GeneralProfile`).
- **Palette latency**: the shell writes `Command palette first results in N ms` to the debug output (attach DebugView); for end-to-end input-to-photon, capture with a high-speed camera or PresentMon's click-to-photon on supported hardware.
- **Refresh rates**: repeat the Home idle and palette measurements at 60, 120, 144 and 240 Hz where hardware allows, with `Ctrl+Shift+F` showing the presented frame rate. The compositor may not present at the panel's maximum in every mode (for example with MPO or VRR differences); record what was observed.

## Results

None yet on reference hardware. Development observations (Windows 11 build 26300, debug builds, not representative):

For each qualification run, record the source SHA, MSIX version and SHA-256, Windows build, GPU and driver, display and power settings, baseline and candidate traces, and the result against each target. Keep the three PresentMon CSVs and the WPR trace per configuration.

- `helios run` on Helios Focus: two calls (start and an island render) took 2.6 ms in total, 28 k fuel, 1.1 MB peak linear memory.
- Helios Core cold start to a successful `health` call through the C# supervisor: well under the 5 s test bound; not timed precisely.
