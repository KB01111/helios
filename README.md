<img src="src/Helios.Launcher/Assets/StoreLogo.png" width="50" height="50" alt="">

# Helios

Helios is a productivity-first workspace for Windows 11 that can also be your Xbox mode home. Home is a desktop for your workspaces and apps; a command palette reaches everything from the keyboard; a dynamic bar shows what is playing and what your plugins are doing; and the Gaming Center keeps Steam, Xbox and Microsoft Store games, local executables and shortcuts in one full-screen library. It is designed for keyboard and mouse first, with full controller support. Everything runs locally.

How it is built, and why: [architecture](docs/architecture/README.md). Writing plugins: [plugin SDK](docs/plugin-sdk/README.md). Measuring it: [performance](docs/performance/README.md).

## Work in Helios

### The desktop

In Xbox mode Helios is the shell: there is no taskbar and no Windows quick settings, so Home is a desktop of its own over your wallpaper (the theme's background: game art, a solid color or your own picture). The same desktop is what Helios shows full screen and in a window on the regular Windows desktop; **Settings → Desktop → Use the Helios desktop in a window** turns it off for windows, which then keep the classic Home:

| Part | What it shows |
| --- | --- |
| **Bar** | Floating islands: Helios and its places on the left, live activities (what is playing, plugin widgets) in the middle, and the status island on the right with the network, volume, battery and time. Select the status island for the Control Center. **Settings → Desktop → Bar** picks the style: **Islands**, **Rail** (one flat, monochrome strip across the top) or **Center clock** (the time and date in an island of their own in the middle). |
| **Clock** | Drawn on the wallpaper, large enough to read from the couch, with the date and a greeting. **Settings → Desktop** chooses **Grand**, **Stacked date** (a huge day number with the month across it) or **Minimal**. |
| **Icons** | The selected workspace's apps, folders, websites and commands, column by column like desktop icons. The desktop shows at most 48 available apps in **All apps**. Open **Games → Apps** to find the remaining apps. Select an icon to open it. |
| **Widgets** | What is playing, washed in the cover art, with progress and controls; a system monitor with CPU, memory and disk as ring gauges (amber from 90%), a live network trace, uptime and a shortcut to Task Manager; today's date large beside a ring of the hours left in the day, over the month; **Jump back in** with your recent games; **Good night**, from 9 PM to 5 AM, a night-sky card with the night as a timeline to 7:00, how much sleep is left, and buttons to sleep (or turn off the display) and lock; and the workspace's plugin widgets. Every card shares one look: edge-lit glass with a header of an icon, a short label and one fact or action on the right. **Settings → Desktop** turns each one on or off. |
| **Welcome** | On first start, a short tour shows the buttons that open almost everything and lets you pick the bar, the clock and the widgets. Run **Welcome tour** from the command palette to see it again. |
| **Dock** | A matte bar floating over the wallpaper. The search button opens the command palette. Your workspaces sit beside it as desktops, and the selected one shows its name. Next come the apps that have windows open, one icon per app with a dot for each, then **File Explorer**, **Switch apps** and **Games**. Icons swell under the pointer or keyboard focus, with their neighbors leaning in, and an app's icon hops as its window comes forward. Below the dock, the desktop shows only messages (key hints appear once you use a controller). |

**Match the accent color to the wallpaper** (Settings → Desktop) retints the bar, the dock, focus and every highlight from the wallpaper's own color, kept readable on dark surfaces.

The system monitor reads Windows' own counters every two seconds, only while the desktop is on screen and Helios is in front. The widgets and the dock read nothing while a game or another app is in front, or while Home is not showing; a game left running behind Helios does not stop them.

### Control Center

Press **View** on the controller, **Ctrl+Shift+A**, or select the status island. A panel slides in from the right:

| Section | What it does |
| --- | --- |
| Session | **Lock**, **Sign out**, **Restart** and **Power** (sleep, turn off display, shut down, return to the desktop) |
| Connect | **Wi-Fi** (with the network's name), **Bluetooth**, **Airplane mode**, **Keep awake** (until Helios closes), **Window tiling**, **HDR** where the display supports it, and **Menu sounds**. Each tile switches with A or Enter. |
| Sound | The default playback device's volume and mute. Left and right change it. |
| Power mode | **Saver**, **Balanced** or **Performance**, the same setting as Windows' power mode. It is hidden on PCs that do not offer it. |
| Now playing | What is playing, with play and pause |

B, Escape or View closes it. Wi-Fi, Bluetooth and airplane mode need the package's radios permission; when Windows refuses a switch, the panel says so.

Right-click an icon for Open, Favorite, Details and Workspaces. Inside a workspace you can also choose **Start when it opens** or **Remove** it. Right-click an open app in the dock to pick one of its windows or close them. Right-click the empty desktop to search, add a folder or website to the workspace, open it, start a new workspace, change the wallpaper or tile open windows again. The dock reads open windows only while the desktop is on screen and Helios is in front.

### Workspaces

Development, Communication, Research, Business, Focus, Entertainment and Gaming come built in. Selecting one in the dock puts its items on the desktop, windowed or full screen. Opening a workspace (**Open** in its menu, or **Open** from the desktop's menu) also starts the items you marked **Start when it opens**. Nothing else launches on its own.

Right-click a workspace in the dock (or press Shift+F10) to rename, duplicate, reorder or delete it, add a folder or website, or export and import all workspaces as a `.helios-workspaces.json` file. The **+** button creates one. To add an app, right-click its icon or tile and choose **Workspaces**. A workspace can carry a graphics level, which applies while it is selected (Focus uses Performance).

**Settings → Appearance → Home** switches between **Desktop** and **Games first**, the original console home with the featured game's hero.

### Command palette

Press **Ctrl+Space** or **Ctrl+P** anywhere in Helios. Type to find apps, games, workspaces, Helios commands, settings pages, themes, plugin commands and media controls. Type a path such as `C:\src\` or `~\Documents` to browse a folder, or arithmetic such as `2^10 / 4` to calculate (Enter copies the result). Up and Down move, Enter runs, Esc closes. Results you pick often and recently rise to the top. A controller works too: D-pad, A and B.

### Dynamic Bar and Dynamic Island

The top bar shows live activities next to the clock: what is playing in any app that reports to Windows media controls (Spotify, browsers, Media Player and others), and widgets from plugins, such as a running focus session. Selecting the media pill expands the **Dynamic Island**, with artwork, progress, previous, play or pause, next, and a button that brings the player forward. Activities only appear while they have something to show.

### Plugins

**Settings → Plugins** lists installed plugins, what each one may do, its state and its resource use, and turns them on or off. Plugins run sandboxed in **Helios Core**, a small background process that starts the first time a plugin is needed and stops when Helios closes or has been idle for two minutes. A plugin has no access to your files, the network, or other apps; permissions it asks for are shown before it runs, and nothing is granted until you choose **Allow**. If Helios recovers from a crash, it starts once in safe mode with only the plugins that ship with it.

Helios Focus ships with Helios: run **Start a focus session** from the palette or the Focus workspace, and a countdown appears in the bar with pause, extend and end controls in the island.

## Install the Windows preview

Helios needs Windows 11 24H2 or later. Build the current x64 preview using the commands below and use the public preview certificate from the same build. Install it from an elevated PowerShell prompt while signed in as the person who will play.

~~~powershell
.\scripts\Install-Helios.ps1 -Package .\artifacts\Helios-Launcher-0.5.0-x64.msix -Certificate .\artifacts\Helios-Preview.cer
~~~

The script trusts the supplied preview certificate and temporarily enables Developer Mode if the gaming-home capability needs it for installation. Windows Settings is the main setup path. For preview automation, `-SetAsXboxHome` selects Helios and adding `-StartInXboxMode` also enables Xbox-mode startup. For an existing install, `-HomeOnly` selects Helios and preserves the current startup setting unless `-StartInXboxMode` is supplied.

In **Helios Settings → About → Updates**, check for a newer version of your installed release stream, then select **Install update** on a compatible standalone MSIX to ask Windows to install it in place. Copies already enrolled in the Stable App Installer feed keep their Windows-managed updates. Optional automatic checks run only when the Settings hub opens (at most every 12 hours), and never install a Preview without your click. Return to Windows, disable active desktop replacement/tiling and exit the separate Helios Desktop before staging; keep the Settings hub open. A standalone `.msix` does not register a background update feed. To follow stable releases automatically, install through the stable update feed instead. Stable is signed with a certificate Windows already trusts, so it needs no `-Certificate`, no elevated prompt and no Developer Mode; run it as yourself:

~~~powershell
.\scripts\Install-Helios.ps1 -AppInstaller https://github.com/KB01111/helios/releases/latest/download/Helios-Desktop.appinstaller
~~~

Only stable releases publish that feed, and it installs the Desktop package. Stable releases are promoted from a preview by `promote-stable.yml` and always signed by the one publisher the package names, because Windows refuses an update signed by anyone else. Previews, including the Xbox package, carry no feed. The in-app installer accepts a newer Preview only if its actual signing certificate matches the installed package and the release declares a durable signer. Otherwise the About page links to the official release instructions; Helios never installs or trusts a certificate for you. See [docs/release](docs/release/README.md).

## Helios Gaming Mode

Opened on the Windows desktop, Helios can replace the Windows UI for the rest of the session. Select **Gaming Mode** in the bar, press **Ctrl+Shift+M**, run **Enter Helios Gaming Mode** from the command palette, or use **Settings → Gaming Mode**. Where Windows has Xbox mode, Helios becomes its home for the session and asks Windows for Xbox mode, so Explorer's taskbar and desktop actually go away and Windows applies its background-process limits. On PCs without Xbox mode, Helios covers the screen as the shell instead and hides Explorer's taskbar for the session, switching it to auto-hide so maximized windows fill the whole screen without it (apps still open at their own window size unless maximized, whereas Xbox mode asks file-path desktop apps to open maximized); Alt+Tab opens the Helios switcher. The taskbar comes back with every way out: Return to Windows, closing Helios, and the next start after a crash.

**Return to Windows** (the same button, Ctrl+Shift+M, the palette or the power menu) leaves Xbox mode and restores the home app that was selected before. Helios then becomes an ordinary minimized window in efficiency mode, so the Windows desktop and taskbar are in front. Win+F11 and Game Bar do the same. If a crash or restart skips this, the next start restores the home app. A home chosen in Windows Settings in the meantime, or **Use Helios instead of the Windows desktop**, is left alone. Helios Gaming Mode applies to the current session.

## Use Helios as the Xbox mode home

The quickest way is **Settings → Gaming Mode → Use Helios instead of the Windows desktop** inside Helios. That one switch selects Helios as the Xbox mode home, makes Windows start in Xbox mode at sign-in, and turns on the Helios sign-in task as a backstop. If a sign-in still lands on the Windows desktop (a restart that skipped Xbox mode, for example), Helios asks Windows for Xbox mode once. On PCs without Xbox mode, Helios opens full screen at sign-in in Helios Gaming Mode, with Explorer's taskbar hidden. Turning the switch off puts back the home app and startup values you had before, unless you changed them in Windows Settings since; then those are left alone. If Helios was already the home before you turned the switch on, there is nothing earlier to put back, so turning it off selects the Xbox app.

You can also open **Settings → Gaming → Xbox mode → Choose home app** and select **Helios Launcher** on builds with a home picker. **Enter Xbox mode on startup** is optional. The built-in Game Bar **Home** and **Library** commands target the selected home on supported builds. `Win+F11` switches between Xbox mode and the desktop. Helios shows its registration, selected home, mode and startup state under **Settings → Gaming Mode**. Its **Desktop** button is available while Xbox mode is active. The power menu exposes Sleep or Turn off display according to the PC's sleep model, plus restart, shut down and sign out.

To go back to the Xbox app, run `.\scripts\Install-Helios.ps1 -RestoreXboxApp` or choose Xbox in Windows Settings. Helios stays installed. See the [compatibility notes](docs/xbox-mode-compatibility.md) for details and rollback.

Helios starts full screen with a short startup animation, which also serves as the loading screen. Press A, B, Enter or Escape to skip it. With **Settings → Accessibility → Visual effects → Animation effects** off, it shows a still title card instead. On the desktop, F11 or **Settings → Full screen on the desktop** switches to a window, and Helios remembers your choice.

## Open the Helios Home overlay

Install the optional **Helios Home for Game Bar** x64 MSIX after installing the launcher. If Windows reports missing framework dependencies, install the x64 dependencies included with the widget build or pass them to `Add-AppxPackage -DependencyPath`.

~~~powershell
$dependencies = (Get-ChildItem .\artifacts\WidgetDependencies\x64\*.appx).FullName
Add-AppxPackage -Path .\artifacts\Helios-Home-0.4.0-x64.msix -DependencyPath $dependencies
~~~

Press `Win+G`, or the controller’s Xbox button when it opens Game Bar, and choose **Helios Home** in the widget menu. Favorite it for quick access. **Helios Home** and **Library** open the matching launcher page. **Back to game** closes the widget. Use `Win+G` again if Game Bar remains open. Inside the launcher, the **Home menu** button or `Ctrl+Shift+H` opens a quick menu for Home, Library, Game Bar and power options. Overlay availability depends on Game Bar and the game’s display mode. [Game Bar fullscreen limits](https://learn.microsoft.com/en-us/xbox/game-bar/known-issues)

## Work and Play: the full-screen shell

As the Xbox mode home, full screen on the regular desktop (F11, or **Full screen on the desktop** under **Display and startup** in Settings) and, by default, in a window on the Windows desktop, Helios presents as the shell: the island top bar, the Work and Play views and a dock over an original wallpaper. Work is the desktop described above (wall clock, icons, widgets and the dock), with **Projects** as its first widget. Turn off **Settings → Desktop → Use the Helios desktop in a window** (or run **Use the classic Home in a window** from the command palette) for a window to keep the Home chosen in Settings instead; full screen and Xbox mode always use the shell. Use **Work** or **Play** in the top bar. Home returns to the view you last used in the running session. **Settings → Appearance → Home** chooses the default at startup.

- **Work** is the desktop. The **Projects** widget lists pinned projects: choose **Pin project** and pick a drive-letter folder, then select a project to open its coding app, start a terminal there, run an installed coding tool from its root, or open the folder. **Change project folder** is in the project's context menu. The dock holds search, your workspaces, the apps with open windows, File Explorer, the window switcher and Games.
- **Play** offers **Resume** when Helios identifies the live window for its tracked game. **Play again** starts the most recently played available game. **Browse games** opens the full library. Use **Switch apps** to return to a game when Windows prevents the direct foreground handoff.
- The status island opens the **Control Center** in both presentations, with sound, radios, HDR, the power mode, media and links to Windows' audio output and display settings. **Desktop** returns to the Windows desktop in Xbox mode; outside it the same button closes Helios.

Helios finds work apps through the Start menu and Windows packages, including T3 Code, Claude, Cursor, OpenCode, Antigravity and VS Code. It checks PATH for supported coding tools such as Codex CLI, Claude Code and Gemini CLI. To add another app, open **Games → Apps** and use **Add file** or **Installed app**. In Xbox mode, desktop apps started from a file path are asked to open maximized; packaged apps and PATH coding tools open however they choose.

The coding shortcut opens T3 Code by default when installed. Change it in **Settings → Apps and switching → Default coding app**. The shortcut opens or activates that app. Use **Terminal here** or **Coding tools here** for commands that need the pinned working directory. Find projects by name in the command palette with **Ctrl+Space**. **Ctrl+Shift+H** opens the Home menu, which also includes File Explorer and Bluetooth.

Work uses an original Helios wallpaper with the default backdrop. Picture and Solid follow the saved theme. Turn on **Settings → Appearance → Xbox Home accent → From wallpaper** to sample an accent when suitable colors are available.

Use **Settings → Bluetooth** to see paired devices and scan for nearby ones. Choose **Pair** and follow Windows prompts. For reconnection and Bluetooth radio controls, open **Windows Bluetooth settings**. **Settings → Windows** links directly to system pages such as Network, Display, Sound, and Windows Update.

### App switcher

The app switcher is a ring of your open apps' icons over a dimmed screen, with a live preview of the selected window in the middle. It lists the same windows as Alt+Tab, Helios included, so it is also the way back home.

| Open it with | Move | Switch | Close the app | Cancel |
| --- | --- | --- | --- | --- |
| Alt+Tab in Xbox mode (hold Alt) | Tab, Shift+Tab, arrows | Release Alt or Enter | Delete | Esc |
| Double-press the Xbox button anywhere, or press it once over a desktop app in Xbox mode | D-pad, stick, LB/RB | A | X | B or the Xbox button |
| **Switch apps** in the in-game overlay or the Home menu | Mouse wheel | Click an icon | | Click outside the ring |

Pointing at an icon highlights it, and resting on it turns the ring to it. The ring springs round on every move, the selected app swells and the halo pulses. A controller also gives a light click in the right motor. Choosing an app zooms through its icon while the app comes forward. Coming back to Helios settles the desktop into place. **Settings → Apps and switching** turns the Alt+Tab takeover off. The Xbox-button paths stay available. Games keep the in-game overlay on a single press of the Xbox button.

**Switcher style** on the same page chooses between the **Ring** and **Frames**. Frames shows your open windows as a row of live previews, like columns on a scrolling desktop: a focus ring in the accent color springs from frame to frame, and the row scrolls when it runs past the screen, with the next frame peeking in. The keys, buttons and pointer work the same in both. At Performance quality, frames show app icons instead of live previews.

### Window tiling

In Xbox mode, app windows snap into tiles as they open, so nothing overlaps. Closing, minimizing or floating a window gives its space back. **Settings → Window tiling** chooses the layout:

| Layout | How it arranges windows |
| --- | --- |
| **Dwindle** (default) | Each new app splits the focused one in half across its longer side, so tiles spiral inward |
| **Master and stack** | The main app takes the left of the screen; the others stack on the right |
| **Scrolling columns** | Each app is a column on an endless row that scrolls to keep the focused one in view. Opening an app adds a column and never squeezes the others |

| Keys | Action |
| --- | --- |
| Win+Arrow | Focus the next window that way |
| Win+Shift+Arrow | Move the window that way (swap places) |
| Win+Ctrl+Arrow | Resize: move the split, or widen and narrow a column |
| Win+F | Fill the screen with the window, until you toggle it back or focus another one |
| Win+Shift+F | Float the window (or tile it again) |
| Win+Q | Close the window |
| Win+Tab | Open the app switcher |

Drag a window onto another one to swap them, or onto another monitor to move it there. Gaps can be None, Small, Medium or Large, and the focused window's border takes the accent color (you can turn that off). Games, dialogs, windows pinned on top and Helios itself always float. Nothing moves while a game is in front: tiles catch up when it leaves. **Tile on the desktop too** extends tiling beyond Xbox mode. Turning tiling off, leaving Xbox mode or closing Helios hands every window back: windows that opened maximized are maximized again, and scrolled-away columns come back on screen. The palette has **Turn on/off window tiling**, **Tile open windows again**, one command per layout, and **Switcher style: Ring** and **Frames**.

## The GPUI desktop shell

`helios-gpui-shell` is an always-on desktop drawn with GPUI, Zed's GPU UI framework, in its own small native process. It shows a slim menu bar (the Helios menu, Work, Play and Games, the clock or [PixelPerch](https://github.com/Rover1218/PixelPerch)'s dynamic island in its middle, a performance readout, and a status cluster that opens the Control Center: Wi-Fi, Bluetooth, sound and brightness sliders, G-Helper on ASUS laptops and Settings shortcuts), your apps, a grid of desktop widgets (Clock, Mode, Controls, System, Night, Projects, Quick launch and Now playing) that you move, resize, pin and hide from their right-click menu or Edit widgets, and a dock (the Helios mark for All apps, pinned and running apps, and your workspaces as a row of dots). **Now playing** shows whatever reports to Windows' media controls (Spotify, browsers, Media Player), washed in its cover art, with progress and controls. Where Explorer's taskbar is gone (Xbox mode or Helios mode), a volume pill above the dock answers the volume keys. Right-click the desktop and choose **Widgets and appearance** > **Use the Windows wallpaper** to draw your own wallpaper under the desktop instead of the Helios sky; it follows wallpaper changes and slideshows. The WinUI app becomes the hub: **Settings** in the shell's top bar opens it on the right page, and closing it leaves the desktop running. When nothing changes on screen, the shell draws no frames. The design is in [docs/architecture/gpui-shell.md](docs/architecture/gpui-shell.md). The middle of the top bar is [PixelPerch](https://github.com/Rover1218/PixelPerch)'s dynamic island (music, search, clipboard, notes, reminders, quick controls and more; MIT, vendored in `native/vendor/pixelperch`): Helios starts it with the desktop, and the bar's side pills and the dock take its glass, colours and shape and follow them when you change its theme in its own Settings. **Hide the dynamic island** in the Helios menu brings back the clock. See [docs/architecture/pixelperch.md](docs/architecture/pixelperch.md).

**Files** opens your Windows Desktop, Downloads and Documents folders beside the widgets. Type to filter names, select with the arrow keys and press **Enter** or double-click to open. **Backspace** erases the filter one character at a time and then goes back. Use **Ctrl+C** for the selected path, **F5** to refresh and **Esc** to return to your shortcuts. Each folder read checks up to 200 entries. Use **Open in File Explorer** for the full listing or to move, rename and delete items.

**Desktop places** also gives you This PC, Downloads and Recycle Bin. Right-click the bin to see its item count and size. Right-click the background or press **Shift+F10** for **Browse files here**, Quick Access, the Desktop folder, settings and **Widgets and appearance**. **New folder on Desktop** creates and opens a uniquely named folder in your Windows Desktop directory. **Hide desktop places** keeps the shortcuts in the menu and saves your preference independently of the app grid.

**Open windows** beside the mode tabs lists individual windows, including minimized ones, with shortcuts to File Explorer and Task Manager. The magnifying glass opens Quick Access. The bar drops labels and then shortcuts as space narrows. Hover over Control Center to read the current volume or mute state.

**Taskbar replacement** is optional. In the Helios menu, choose **Replace the Windows taskbar**. In a window this saves the preference for full screen. Press **F11** to switch views. Once the guard confirms replacement, **Show Windows taskbar temporarily** reveals the Windows tray. **Bring back the Windows taskbar** keeps Helios open. **Return to Windows** (**Ctrl+Alt+Shift+W**) also turns off Helios tiling and minimizes the shell.

With the current launcher MSIX installed, open **Settings → Desktop → Open Helios Desktop**. It starts in a window on the regular Windows desktop. Press **F11** to switch between the full desktop and a window. Select **Windows startup settings** on the same page and turn on **Helios Desktop** to start it in a window when you sign in. The launcher retains its own startup option for Xbox-mode and full-screen Home. If you previously added **HeliosShell** to Startup or the Run key, remove that old entry when switching to the packaged startup task.

**Work** is the GPUI desktop. **Play** opens the hub's game home and **Games** opens its library. Both routes also work when the hub is closed. Projects and the coding-app choice come from the hub's workspaces and **Settings → Apps and switching**. Existing GPUI project pins are imported the first time the updated hub loads its workspaces.

For development, build it and run it in a window:

~~~powershell
cd native/shell
cargo build --release
.\target\release\helios-gpui-shell.exe --windowed   # or --desktop for full screen; F11 switches
~~~

Both processes read the same `theme.json` in the installed hub's data folder. The developer-run shell also accepts `--data-dir <folder>` or `HELIOS_DATA_DIR`. Save a valid theme file to apply its changes immediately, or pick an accent in **Settings → Appearance**. **Settings → Appearance → Desktop theme** (or the desktop's right-click menu) switches between **PixelPerch**, the default (see-through liquid glass in the colours of the island in the top bar), **Ink** and **Blue Space**; switching keeps your accent. Use `sdk/schemas/helios-theme.schema.json` for editor completion.

| Key | Action |
| --- | --- |
| Ctrl+Shift+F | Show or hide the telemetry pill (fps, slowest frame, display rate) |
| F11 | Switch between full-screen desktop and a window |
| Ctrl+Space | All apps; type to filter, Enter to open |
| Arrow keys, Enter, Shift+F10 | Move through the app grid, open an app, open its menu |
| Tab, Enter or Space, arrows | Focus and operate Control Center controls. Home and End take a slider to either limit. |
| Escape | Close a menu or All apps |

Right-click an app for **Run as administrator**, **Open file location** and pinning to the desktop or the dock. Drop folders on **Projects** to pin them. Each project row opens the folder in File Explorer, in Windows Terminal (`wt`), or in your coding app.

### Desktop operator

The packaged `helios.exe` alias and the local copy beside `helios-guard.exe` accept `--json`.
Run `scripts/Build-Native.ps1 -Desktop` to stage the local tools in `native/shell/target/release`.
Use `--data-dir <folder>` or `HELIOS_DATA_DIR` for offline file operations. Live commands always address
the signed-in user's shell and Core pipes. A null service in `status` means no reply. Core starts on demand.

| Command | Scope |
| --- | --- |
| `helios status`, `helios doctor` | Read live state, configuration and available guard checks. A successful diagnostic command can report unavailable services. |
| `helios doctor --fix` | Create a missing default theme and ask the guard to repair stale recovery state. |
| `helios recover` | Run emergency guard recovery. This changes Windows taskbar state. The independent `helios-recover` alias also remains available. |
| `helios workspace list`, `switch <id>` | Use a listed ID, or `desktop` for Work. |
| `helios workspace create <name>`, `rename <id> <name>`, `delete <id>` | Requires a connected Launcher. Check the list before retrying a timed-out change. |
| `helios wm layout mosaic`, `layout code`, `retile`, `toggle` | Send a request to the desktop tiler. Check the resulting state with `status`. Code may launch configured apps. |
| `helios theme list`, `set "Blue Space"`, `import <file>`, `export <file>` | Theme import replaces the selected theme. Export requires a new file. |
| `helios plugin list`, `inspect <id>`, `enable <id>`, `disable <id>` | Requires Core. Review new permissions in the Hub. |
| `helios diag export [path.zip]` | Create a new ZIP containing diagnostic checks, panic counts and basic system information. Raw logs and memory dumps are excluded. |

In Overview, select a workspace and reopen Overview to rename it, change its order or delete it.
Use **F6** to reach the controls. **Ctrl+W** requests a close for the selected window while the grid has focus.
In Stage Editor (**Ctrl+Shift+E**), **Ctrl+S** saves and **Escape** cancels the preview.

## Console themes

**Settings → Appearance** restyles Helios live, and the theme is saved on this PC.

| Option | Choices |
| --- | --- |
| Home layout | **Shelves** (a hero plus Jump back in and Favorites shelves), **Spotlight** (a tall hero and one compact shelf), **Cinema** (full-strength art with a slim carousel), **Grid** (every game in a wrapping grid) |
| Tiles | Landscape, Covers (uses Steam's portrait art when the client has cached it), Square |
| Corners | Sharp, Soft, Round |
| Accent | Nine colors, dark blue first. Button text switches between dark and light, and accent-colored labels are lightened just enough to stay readable on the navy surfaces. Toggles, progress bars and sliders wear the accent too, not the Windows accent color. |
| Background | Art from the focused game, a solid color, or your own picture (Helios keeps a private copy) |
| Tile labels | Always, or only on the focused tile so the shelf reads as pure art |
| Background brightness | 40% to 150% of the layout's normal strength |
| Extras | Navigation hints, the clock (12- or 24-hour) and the battery level can be turned on or off |

Six presets are built in: **Midnight** (the default: a dark blue accent on deep navy), Tide, Ember, Marquee, Arcade and Slate. Existing installs move to the dark blue accent once when they update, keeping their layout, tiles and background; an accent you choose after that stays. **Export theme** saves the current theme as a `.helios-theme.json` file, and **Import theme** loads one.

## Graphics

Helios draws its effects on the Windows compositor, with Win2D for the blur, the color grade, the focus glow, the light shapes and the particles, so animations run off the UI thread and stay smooth while the library loads. **Settings → Graphics** works like a game's quality setting:

| Effect | Performance | Balanced | Ultra |
| --- | --- | --- | --- |
| Spring motion, screen transitions, staggered shelves | Yes | Yes | Yes |
| Glow ring and light sweep on the selected tile | Ring only | Yes | Yes |
| Aurora: pools of light in the focused game's colors | 3, still | 4, drifting | 6, drifting |
| Light rays falling from the top right | Off | 3 | 5 |
| Floating light particles, tinted like the ambient light | Off | Yes | Denser |
| Living background: a slow zoom and pan of the art | Off | Yes | Yes |
| Background blur and color grade | Off | Yes | Stronger |
| Pointer highlight on tiles | Off | Yes | Yes |
| Tile shadows | Off | Hovered or focused tile | Every tile |
| Art parallax under the pointer | Off | Off | Yes |
| Frosted glass on the power menu | Off | Yes | Yes |
| App switcher: live window preview | Off (icon) | Yes | Yes |
| App switcher: halo glow and pulse | Off | Yes | Yes |

The app switcher is driven by one animated angle on the compositor. Every icon's position, size and brightness is an expression of that angle, so turning the ring takes no per-frame UI-thread work. The live preview is a DWM thumbnail drawn straight from the app's own surface. Icons come from the Windows shell on a dedicated thread and are cached briefly. Helios drops them, with its artwork cache, whenever a game has the foreground. Shelves have no scrollbars. The focused tile glides to the middle of its row, and the mouse wheel scrolls a row sideways.

The aurora takes up to three colors from the focused game's art and fills in related hues when the art has fewer, so a red game washes the screen in reds, oranges and magentas rather than one flat tint. Each pool drifts on its own slow path while it turns, breathes and shimmers, and the rays sway and flicker like light through haze. All of it is driven by one clock on the compositor, so it costs the UI thread nothing.

The particle and living-background switches under the quality buttons turn those effects off at any level. Living background covers the zoom and pan of the art, the drifting aurora and the light rays; with it off, the aurora still colors the screen but stands still. The switches never turn on an effect that the quality level excludes.

Pointing at a tile lifts it, and resting on it for a moment features it in the hero, like keyboard focus does. Clicking springs the tile down. Playing a game grows its launch card out of the tile or art you chose. Cinema keeps the art sharp at every level. Helios stops every continuous effect, including the particles, the living background and the breathing focus ring, and frees the backdrop's GPU memory whenever a game has the foreground. With **Animation effects** off in Windows, Helios does not animate. With **Transparency effects** off, it skips blur and glass.

### High refresh rates

Every continuous effect is a compositor animation, so it runs at the display's own refresh rate: 60, 120, 240 Hz or more, with no frame cap in Helios. The background blur and color grade are baked once per picture into a small texture, instead of being recomputed across the whole screen every frame, which keeps the GPU cost per frame low enough for 240 Hz on integrated graphics. Press **Ctrl+Shift+F** to show the frame rate, the longest recent frame and the display's refresh rate. While the counter shows, the UI thread renders every frame so it can measure them, so turn it off again when you're done.

Helios does not use Direct3D 12. Its effects are drawn by the Windows compositor and Win2D, which use Direct3D 11. Direct3D 12 helps engines that submit thousands of draw calls a frame. A dashboard draws a few dozen textured layers, so it would add a second device and its own presentation path without making motion smoother or input faster.

### HDR and Auto HDR

**Settings → Display → HDR** shows whether the display supports HDR, whether it is on, and whether Windows **Auto HDR** is on. Auto HDR gives DirectX 11 and 12 games without HDR of their own an HDR picture, but only while the display is in HDR. **Use HDR** switches HDR on every HDR-capable display, the same switch as Windows Settings. **Switch to HDR while a game runs** turns HDR on just before Helios starts a game and back off when the game has ended, so the desktop stays in SDR and games still get HDR and Auto HDR. Helios only turns off HDR that it turned on itself, and apps never switch the mode. Auto HDR itself stays a Windows setting: **Windows HDR and Auto HDR settings** opens it. In HDR, Windows shows Helios's own interface at the SDR content brightness.

Windows shows SDR apps in HDR through the piecewise sRGB curve, which lifts dark tones compared with the gamma 2.2 of an SDR display, so a dark interface looks gray and washed out. **Keep dark tones deep in HDR**, on by default, remaps the dashboard, the in-game overlay and the app switcher while their display is in HDR, so their shadows match an SDR display again to within a fraction of a level. The see-through overlay and switcher keep their transparency exactly as drawn, so the dim over a game stays the same strength. It turns itself on and off as HDR changes. It costs one extra full-screen pass per frame, about a tenth of an integrated GPU at 1600p and 240 Hz, and nothing in SDR. Games are not affected.

## Motion and sound

**Settings → Motion** tunes how Helios moves:

| Option | Choices |
| --- | --- |
| Animation speed | Relaxed, Standard, Snappy. Scales every animation and spring. |
| Screen transitions | **Zoom** (screens rise out of the background with depth; opening a game pushes in), **Slide**, **Fade** |
| Selected tile | **Glow ring** (a breathing ring of light around the tile) or **Accent border** |
| Selected tile size | Subtle, Standard, Large |
| Light sweep | A band of light crosses the tile as it is selected |
| Anchored shelves | The selected game stays at the start of the row and the shelf slides beneath it |
| Feature the game under the pointer | Resting the pointer on a tile features it in the hero |
| Motion curve | How things arrive: **Fluent** (fast start, soft landing), **Gentle** (sine), **Expressive** (back ease, a small overshoot), **Springy** (elastic), **Bouncy** (bounce) or **Crisp** (exponential). The preview under the choices plays the curve; select it to replay. Fades, exits and the background keep their own calm curves. |
| Animate layout changes | Apps that open or close slide in and out of the dock, workspace pills make room for the selected name, widgets close gaps, desktop icons glide when they reflow, and the desktop dims and steps back behind the Control Center and the command palette. |
| Parallax scrolling | The background trails long pages (Games, Settings) as they scroll, and a game's art drifts inside its frame on its Details page. |

All of these follow **Animation effects** in Windows: with it off, nothing animates. How they are built: [motion architecture](docs/architecture/motion.md).

**Reset motion, sound and display options** restores the defaults. **Settings → Sound** controls the volume of the original Helios menu sounds for navigation, scrolling and actions in the launcher and overlay. Turn off **Menu sounds** to mute them. These preferences are saved on this PC and are not part of exported themes.

Settings opens on a sidebar of categories. Moving through it with the arrow keys or the D-pad previews each page, and Right moves into the page. On narrow screens the categories become a row above the page.

## In-game overlay

While a game is in front, press the **Xbox button** on the controller or **Ctrl+Shift+H** to open Helios over it. A frosted panel slides in from the left with the game's art, your play time, the clock and battery, and these choices: **Resume game**, **Helios Home**, **Library**, **Quit game** and **Power** (Sleep, Restart, Shut down). Use the mouse, the arrow keys and Enter, or the D-pad and A. Escape, B or the Xbox button again returns to the game, and clicking the game closes the panel.

Steam games keep the Steam overlay. Helios recognizes anything Steam installed, and the Steam client, and leaves the Xbox button and Shift+Tab to Steam. Helios counts a window as a game when you launched it from Helios or when it fills the whole monitor. It takes Ctrl+Shift+H only while such a window is in front, so desktop apps keep the shortcut; inside Helios, Ctrl+Shift+H opens the Home menu instead. Over Helios itself, the Xbox button returns to Home.

**Quit game** asks the game to close, as its own close button would, so games that prompt to save still can. If Game Bar opens as well when you press the Xbox button, turn off **Open Game Bar using this button on a controller** in **Settings → In-game overlay → Game Bar settings**, or turn the Helios overlay off there. Games running in exclusive full screen can draw over any overlay; borderless or windowed full screen works best.

## Controls

| Controller | Keyboard | Action |
| --- | --- | --- |
| D-pad or left stick | Tab, Shift+Tab, arrow keys | Move |
| A | Enter or Space | Select |
| B | Escape | Back |
| X | Ctrl+K | Search the library. X opens the on-screen keyboard. |
| Y | Ctrl+D | Favorite the focused game |
| LB / RB | Ctrl+Tab / Ctrl+Shift+Tab | Switch tabs |
| LT / RT | | Change the library filter |
| Menu | | Settings |
| View | Ctrl+Shift+A | Control Center: session and power, radios, volume, power mode and media |
| Xbox button | | Home in Helios. Over a game, the Helios overlay, or the Steam overlay for Steam games. |
| | Ctrl+Shift+H | Inside Helios, the Home menu. Over a non-Steam game, the Helios overlay. |
| | F11 | Full screen on the desktop |
| | Shift+F10 or right-click | Play, favorite or view details for a game tile |

**Settings → Input** lets you disable controller navigation or keep keyboard and mouse hints when using a controller.

The mouse works everywhere: point at a tile to preview it, click to open its details.

**Games → Add file** adds a game executable or shortcut. **Installed app** adds a registered Windows title. Turn on **Settings → Start Helios at Windows sign-in** to open Helios after a regular desktop sign-in. The package also registers `helios-launcher://home` and `helios-launcher://library` to start Helios or bring it to the front on that page.

## Build

Use the .NET 10 SDK, the Rust stable toolchain (`rustup`, with the `wasm32-wasip2` target) and Windows 11 x64. The .NET projects restore the Windows App SDK and build tools from NuGet. Build Helios Core and the bundled plugins first; the launcher packages them when they exist, and without them Helios runs with plugins reported as unavailable.

~~~powershell
rustup target add wasm32-wasip2
.\scripts\Build-Native.ps1 -Check -Desktop   # check and build Core, bundled plugins, and the desktop
dotnet build Helios.slnx -c Release -p:Platform=x64
dotnet test tests/Helios.Library.Tests/Helios.Library.Tests.csproj -c Release -p:Platform=x64
dotnet test tests/Helios.Plugin.Tests/Helios.Plugin.Tests.csproj -c Release   # C# client against the real Rust core
powershell -NoProfile -File tests/Install-Helios.Tests.ps1
dotnet run --project src/Helios.Launcher/Helios.Launcher.csproj -c Debug -p:Platform=x64 -p:SelfContained=true
~~~

The GPUI desktop shell is its own Cargo workspace, kept out of `native/` so that building Helios Core never compiles GPUI:

~~~powershell
cd native/shell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release
~~~

The run command registers an unpacked development package and requires Developer Mode. To build a self-contained x64 launcher package and sign it with a development certificate, run the following commands from the repository root.

~~~powershell
New-Item -ItemType Directory -Force artifacts | Out-Null
winapp cert generate --manifest src/Helios.Launcher/Package.appxmanifest --output artifacts/Helios-Preview.pfx --export-cer --if-exists Skip
dotnet build src/Helios.Launcher/Helios.Launcher.csproj -c Release -p:Platform=x64 -p:SelfContained=true -p:WindowsAppSDKSelfContained=true -p:GenerateAppxPackageOnBuild=true -p:AppxBundle=Never -p:UapAppxPackageBuildMode=SideloadOnly -p:AppxSymbolPackageEnabled=false
Copy-Item src/Helios.Launcher/AppPackages/Helios.Launcher_0.5.0.0_x64_Test/Helios.Launcher_0.5.0.0_x64.msix artifacts/Helios-Launcher-0.5.0-x64.msix
winapp sign artifacts/Helios-Launcher-0.5.0-x64.msix artifacts/Helios-Preview.pfx
~~~

The optional widget uses Visual Studio MSBuild with UWP tools and the Windows SDK 10.0.26100.0. Run from a Visual Studio Developer PowerShell.

~~~powershell
msbuild src/Helios.GameBarWidget/Helios.GameBarWidget.csproj /restore /m /p:Configuration=Release /p:Platform=x64 /p:GenerateAppxPackageOnBuild=true /p:UapAppxPackageBuildMode=SideloadOnly
Copy-Item src/Helios.GameBarWidget/AppPackages/Helios.GameBarWidget_0.4.0.0_x64_Test/Helios.GameBarWidget_0.4.0.0_x64.msix artifacts/Helios-Home-0.4.0-x64.msix
winapp sign artifacts/Helios-Home-0.4.0-x64.msix artifacts/Helios-Preview.pfx
New-Item -ItemType Directory -Force artifacts/WidgetDependencies/x64 | Out-Null
Copy-Item src/Helios.GameBarWidget/AppPackages/Helios.GameBarWidget_0.4.0.0_x64_Test/Dependencies/x64/*.appx artifacts/WidgetDependencies/x64
~~~

For headless UI checks during development, set `HELIOS_INSPECT` to an existing folder before starting an unpackaged build. Helios keeps its windows off-screen and never takes the foreground. When the app switcher opens (for example through UI Automation: **Settings**, then **Open the app switcher**), it writes a timed series of frames to that folder.

Keep the PFX locally. Distribute the MSIX and, for private preview builds, its public CER.

The original UI framework choice and Xbox mode home design are in [docs/superpowers/plans/2026-11-27-xbox-home-and-launcher-ui.md](docs/superpowers/plans/2026-11-27-xbox-home-and-launcher-ui.md). The current architecture, decisions, platform constraints and continuation plan are in [docs/architecture/README.md](docs/architecture/README.md).
