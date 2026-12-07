# Windows Xbox mode compatibility

Helios is an x64 desktop app for Windows 11 24H2 or later. The options under **Settings → Gaming → Xbox mode** depend on the form factor, market and OS build. [Microsoft Xbox mode setup](https://support.microsoft.com/en-us/servicing/os/windows/docs/2025/10/windows-gaming-full-screen-experience)

## How Helios becomes the Xbox mode home

Windows lists an app under **Choose home app** when its package declares two things:

- the `windows.gamingApp` app extension
- the `Microsoft.appCategory.gamingHome_8wekyb3d8bbwe` custom capability

Helios declares both in `Package.appxmanifest` and ships the capability descriptor as `CustomCapability.SCCD`. The descriptor is for development (catalog `FFFF`). The preview installer temporarily enables Developer Mode when needed and restores the previous setting. The **Helios registration** row checks the Windows extension catalog, while **Selected home app** reports the current per-user setting. [Microsoft custom capability documentation](https://learn.microsoft.com/en-us/windows-hardware/drivers/devapps/faq-on-custom-capabilities)

The selection is stored per user in `HKCU\Software\Microsoft\Windows\CurrentVersion\GamingConfiguration`:

| Value | Meaning |
| --- | --- |
| `GamingHomeApp` | AUMID of the home app. For Helios this is `KB01111.HeliosLauncher_<publisher id>!App`. The Xbox app is `Microsoft.GamingApp_8wekyb3d8bbwe!Microsoft.Xbox.App`. |
| `StartupToGamingHome` | `1` makes Windows start in Xbox mode at sign-in. |

Choose the home in Windows Settings, or turn on **Settings → Gaming Mode → Use Helios instead of the Windows desktop** in Helios, which writes both values (and remembers the previous ones, so turning it off restores them). The package declares `desktop6:RegistryWriteVirtualization` disabled with the `unvirtualizedResources` capability for this: without it, MSIX would redirect the write into a private hive that Windows never reads. The preview script also supports explicit choices with `-SetAsXboxHome` on install or `-HomeOnly` for an existing install. Both preserve the startup setting by default. Adding `-StartInXboxMode` enables it.

## Game Bar Home and Library

Helios handles these Windows shell protocol activations when the selected home receives them.

| Entry point | Activation | Helios |
| --- | --- | --- |
| Game Bar **Home** | `windows.gaming:///home` | Comes to the front, full screen. Xbox mode shows the session's Work or Play Home view, with the configured default used at cold start. |
| Game Bar **Library** | `windows.gaming:///library` | Comes to the front, full screen, on the unfiltered Games library. |
| Cold start from either one | Same URI | Opens on that page after the startup animation. |

Windows owns the `windows.gaming` scheme and delivers these activations to the selected home. Helios records a known shell activation in `gaming-home.seen` as historical evidence. A missing selection displays **Unknown**. Overlapping warm activations use the latest requested destination and reuse the main window.

The optional **Helios Home for Game Bar** widget has its own package and uses the install’s `helios-launcher://home` and `helios-launcher://library` links. Open it with `Win+G` and choose **Helios Home**. The Xbox button can also open Game Bar when enabled in Windows. **Back to game** closes the widget. `Win+G` dismisses the Game Bar itself if it stays open. Games using exclusive fullscreen and some graphics APIs can prevent Game Bar from appearing. [Widget SDK](https://learn.microsoft.com/en-us/xbox/game-bar/overview) · [Game Bar fullscreen limits](https://learn.microsoft.com/en-us/xbox/game-bar/known-issues)

## Runtime behavior

| Situation | Behavior |
| --- | --- |
| Any start | Helios reads its display and theme settings before the first frame, opens full screen (unless you turned that off for the desktop), and plays its startup animation while the library loads. |
| Restart with Helios as home and Xbox mode at startup | Expected on a qualified configuration. Check `activation.log` for `xboxMode=active home=helios` and confirm the first interactive screen. |
| Game Bar **Home** or **Library** while Helios runs | The single-instance redirect requests the foreground and routes the existing window to the requested page without replaying the intro. The log records the route and whether the foreground request succeeded. |
| Xbox mode turns on or off while Helios runs | Helios subscribes to `RegisterGamingFullScreenExperienceChangeNotification`. It goes full screen in Xbox mode and returns to the saved desktop window mode afterwards. |
| Leaving Helios in Xbox mode | The top-right button becomes **Desktop** and calls `SetGamingFullScreenExperience(false)`, so you don't end up in an empty session. Escape and F11 do not leave full screen in Xbox mode. |
| Desktop sign-in | The opt-in startup task, **Settings → Start Helios at Windows sign-in**, opens Helios full screen. |
| Alt+F4, the taskbar, or **Settings → About → Close Helios** while Helios is the active Xbox home | Helios offers **Return to desktop** first. Closing Helios anyway needs a second confirmation. |
| **Full screen on the desktop** in Xbox mode | The toggle shows and saves the desktop preference only. Xbox mode always keeps Helios full screen. |
| Crash while Helios is the active Xbox home | Helios logs unexpected UI and fatal errors to `crash.log` and requests Windows Error Reporting restart for eligible crashes or hangs. A deliberate exit unregisters. |
| Damaged `library.db` | Helios moves the file aside as `library.db.corrupt-<time>`, starts an empty library, rescans installed games, and says so in **Settings → About**. |
| Entering or leaving Xbox mode from Helios | If Windows answers that the change applies after a restart (handhelds with **Enter Xbox mode on startup** do this to restore background-app limits), Helios says so instead of reporting a failure. |
| **Use Helios instead of the Windows desktop** on | Helios is the home, Xbox mode starts at sign-in and the sign-in task is on. A sign-in that lands on the desktop anyway asks for Xbox mode once (`activation.log`: `replacement=enterXboxMode`). Without Xbox mode the sign-in task opens Helios full screen. If the home or startup value was changed in Windows Settings since, the switch says so. |
| Restart required | When Windows answers a mode change with "applies after restart", **Settings → Gaming Mode** shows **Restart required** and a **Restart now** button. It always asks for confirmation first. |
| Startup optimizations | Shown as *configured* only when Helios is the selected home and Xbox mode starts at sign-in, and always with the note that Helios cannot verify them: Windows has no API that reports which background limits it applied. Full-screen presentation is never reported as Xbox mode. |
| Helios mode without Xbox mode ends abnormally | `helios-guard.exe` watches the Helios process that hid Explorer's taskbar and puts the taskbar and its auto-hide setting back the moment that process ends, including a fail-fast or Task Manager. It also hides the taskbar again after an Explorer restart or a display change while Helios mode is on. |
| After a crash | The next start runs once in safe mode: optional plugins stay off and only plugins that ship with Helios can load. **Settings → Plugins** says so. The following start is normal. |
| Helios Core | Starts only when a plugin is first needed, never at startup. It exits with Helios, after two idle minutes, or on request. If it crashes it is restarted on the next use, with backoff; after five crashes in two minutes plugins stay off until **Settings → Plugins → Try again**. The shell keeps running either way. |
| Sleep and resume | Controller polling stops during suspend and waits for neutral input on restart. Helios refreshes the clock and battery on wake and queues a library scan for the foreground after a manual wake. |
| Alt+Tab in Xbox mode | A low-level keyboard hook, installed only in Xbox mode with **Settings → Apps and switching** on, shows the Helios app switcher. Only Tab and the switcher's keys are swallowed while Alt is held. Alt itself always reaches the app. If Helios has nothing to show, it replays Tab so the Windows switcher appears. Elevated windows keep the Windows switcher. |
| Xbox button over a desktop app in Xbox mode | Opens the app switcher. Xbox mode shows apps full screen, so known work apps (T3 Code, editors, browsers, terminals) and apps on the Apps shelf are not mistaken for borderless games. |
| Power menu | **Sleep** requests S3 sleep. On Modern Standby PCs, **Turn off display** sends a display-off request. Actual standby depends on Windows and the PC. **Restart**, **Shut down** and **Sign out** ask for confirmation. |

## Staying light while a game runs

When another app or game takes the foreground, Helios stops controller polling and pending backdrop work and cancels discovery. After a three-second grace period it also stops the clock, drops its artwork cache, and applies EcoQoS and below-normal process priority. On reactivation it restores normal priority and uses the loaded library while any deferred scan resumes. The widget loads on demand and has no periodic work or game process hooks.

The launcher honors **Settings → Accessibility → Visual effects → Animation effects** at launch. With animations off, focus scaling, page transitions and backdrop changes have no animation.

## Verification on the development PC

The v0.2.0 development package appeared in **Choose home app** on Windows 11 build `26300.10075`. Compare newer builds with the [current test plan](superpowers/plans/2026-11-29-helios-xbox-hardening.md). Native sign-in, sleep models, controller reconnect, crash restart and game frame times require their own runs with the candidate being qualified.

## Verify your setup

For a new preview, record the source SHA, MSIX version and SHA-256, Windows build, GPU and driver before installing. Use a disposable Windows session for install and upgrade checks and a supported physical PC for Xbox-mode and frame-time checks.

- On a clean install and after upgrading from the previous preview, open **Settings → Desktop → Open Helios Desktop**. Verify that Play and Games reach the hub with it closed and already open. Change the coding app, then pin and unpin a project on each surface and verify the other surface updates. Repeat after closing the hub.
- In GPUI Control Center, verify Tab and Shift+Tab, Enter and Space for buttons, arrows and Home/End for the sliders, and Escape returning focus to the trigger. With Windows audio muted, set the slider to zero and verify the mute indicator matches Windows. Then raise the slider and toggle mute again.
- Enable **Helios Desktop** in Windows Startup settings and sign in to a regular desktop session. Disable it and sign in again. Verify removal through Windows Apps clears the packaged startup entry. Test the launcher’s separate Xbox-mode home and sign-in paths below.

1. Install with `scripts/Install-Helios.ps1`. Open **Settings → Gaming → Xbox mode** and confirm that Helios appears under **Choose home app**.
2. Select Helios, turn on **Enter Xbox mode on startup**, and restart. Helios should be the first screen, and the controller should respond.
3. Open Game Bar and press **Home**. You should return to the same Helios window.
4. Launch a game, close it, and confirm that you land back in Helios.
5. Check `activation.log` in the package's LocalState folder for the activation kind, the Xbox mode state and the home app.
6. Repeat Game Bar **Home** and **Library** with the launcher closed and open, including from the Apps filter. Verify keyboard/mouse and a reconnecting controller, resume the same Steam, manual, and packaged game instances where available, and return to Windows. Collect the [performance traces](performance/README.md#method) separately.

## Roll back

- Turn off **Settings → Gaming Mode → Use Helios instead of the Windows desktop** in Helios, run `scripts/Install-Helios.ps1 -RestoreXboxApp`, or choose Xbox in **Settings → Gaming → Xbox mode → Choose home app**.
- Use **Desktop** in Helios, Game Bar, Task View or Win+F11 to reach the Windows desktop.
- Uninstalling Helios from **Apps** also removes it from the home picker.

Community projects such as [AnyFSE](https://codeberg.org/ashpynov/AnyFSE) and [FullScreenExperienceShell](https://github.com/driver1998/FullScreenExperienceShell) use the same extension and capability.
