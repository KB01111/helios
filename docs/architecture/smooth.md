# Smooth on Helios Desktop

The desktop build pins [KB01111/smooth at 0b93af7](https://github.com/KB01111/smooth/tree/0b93af734ee2cc3ff02f89d10e24eb874bd22107), based on [fursonek/smooth](https://github.com/fursonek/smooth). The companion runs as a separate GPL-3.0-only program. Its license and patched source archive travel beside the executable in the MSIX. The patch is maintained in this repository.

## Build and inspect

Run from the repository root in PowerShell on Windows 11 with Rust and the MSVC build tools. The first build fetches the pinned Git commit. A full desktop package uses the same build through Build-Native.ps1 with -Desktop.

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:7ffb66026af9ee29701371f9955cc7e159049001bd2696d2d82129d3f0d9dd15 -->

~~~powershell
./scripts/Build-Smooth.ps1 -DebugBuild -Check
Push-Location native/shell
cargo build --locked -p helios-gpui-shell
Pop-Location
Push-Location native/vendor/pixelperch
cargo build --locked --features helios
Copy-Item target/debug/pixelperch.exe ../../shell/target/debug/pixelperch.exe -Force
Pop-Location
$bin = "native/shell/target/debug"
& "$bin/helios-smooth.exe" --render bar "$env:TEMP/helios-bar.png" screen=1366x768
& "$bin/helios-smooth.exe" --render switcher "$env:TEMP/helios-switcher.png"
& "$bin/helios-gpui-shell.exe" --desktop
~~~

Render mode uses Smooth's example data. A live check needs the full desktop. Test with no other shell replacements in an isolated Windows session. Verify the bottom edge at normal and high DPI, Home, Start, quick settings, keyboard switching between two applications, search and Escape. Verify a single top indicator on volume and brightness changes and an allowed notification. F11 should return control to Windows. Closing the hosted companion should restore GPUI controls. Closing Helios should leave no hosted Smooth process.

## Ownership and recovery

- GPUI starts the sibling executable with a private Smooth directory under the Helios profile. In hosted mode Smooth uses its non-takeover path. Helios retains taskbar policy, the guard, workspace state and the WinUI hub. Helios reserves 68 logical pixels for the hosted bar. Hosted Smooth uses the bottom edge at 100% size with a gap of 6 logical pixels; the other appearance settings remain available. Smooth uses the Windows work area when the Helios guard is inactive. The GPUI layout editor controls classic bars.

<!-- /coderabbit-ai-generated:v1 -->
- After Smooth creates its screens it writes a ready message to stdout. Helios then hides its bar and dock and gates the original keyboard handlers. Work enables Smooth's keyboard handling. Play and Games pause it. Windows Start and Alt+Tab preferences are respected on launch. A closed input pipe tells Smooth to quit. The supervisor times out a failed startup and waits for exit before another launch.
- Smooth sends only Work, Play, Games and settings requests back to the shell. No command lines, paths or arbitrary URIs are accepted. A separately running Smooth keeps its own keyboard and settings. Helios observes the window without sending it requests. Its menu has no Helios-specific entries.
- Smooth owns its native composition animations. GPUI selection tracking uses the same normal-speed follow spring (22 rad/s, damping ratio 0.82) and overview expansion uses the panel spring (15 rad/s, 0.78). Reduced motion snaps to the target. PixelPerch retains its own popup renderer.
- The Helios build of PixelPerch applies its indicator policy in memory on startup and reload. It does not register clipboard, capture or search shortcuts. Only the notification panel is loaded. Separate installations remain under their own control.
