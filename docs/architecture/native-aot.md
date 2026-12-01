# Native AOT

Helios ships with **ReadyToRun** today. Native AOT is the goal for the shell, but it is not switched on until the AOT build passes the acceptance checks below. This page records where things stand, measured on 2026-12-01, and how to reproduce it.

Native AOT is not a garbage-collection switch: an AOT app still has the .NET GC. What it changes is startup (no JIT), working set (no JIT, no IL), and what code is allowed to do (no runtime code generation, no unannotated reflection, no built-in COM marshalling). Hot paths stay allocation-free either way; that is a design rule, not an AOT feature.

## Status

| Component | State |
| --- | --- |
| `Helios.Library` | `IsAotCompatible`, trim and AOT analyzers on, warnings are errors. JSON uses source-generated contexts (`HeliosJson.cs`). |
| `Helios.Plugin.Client` | `IsAotCompatible`, warnings are errors. Protocol JSON is hand-written with `Utf8JsonWriter` plus a source-generated context. |
| Helios Core, plugins | Rust and WebAssembly; not .NET. |
| Launcher, ReadyToRun (shipping) | Publishes and runs. Headless smoke run: Home with workspaces renders, reaches `DashboardInteractive`, no crash. |
| Launcher, Native AOT | Publishes with 0 trim/AOT warnings and runs. Headless smoke run: Home with workspaces renders and reaches `DashboardInteractive`; driven through UI Automation, Settings → Plugins starts Helios Core, completes the handshake and lists Helios Focus; Core exits with the shell. No crash. |

### Comparison with `master` (same machine, same publish command)

| | `master` (90a6a54) | This branch |
| --- | --- | --- |
| Trim/AOT warnings at publish | 22 (IL2026 ×8, IL3050 ×12, IL2050 ×2) | 0 |
| `Helios.Launcher.exe` | 11.1 MB | 14.3 MB |
| At runtime | Crashes in `ConsoleTheme.FromJson`: reflection-based JSON is disabled | Runs |

The extra size is the new workspace, palette, bar, plugin client and lifecycle code.

Single unpackaged runs on the development machine (not benchmarks; see the acceptance checks): window shown after 1.0 s with AOT and 3.1 s with ReadyToRun; `DashboardInteractive` after 2.1 s and 4.2 s.

### Fixed on the way

1. **Reflection JSON** (`ConsoleTheme`, `UiPreferences`, workspaces): source-generated contexts with `JsonStringEnumConverter<T>` subclasses. Output is byte-identical; the existing theme tests pass unchanged.
2. **Resource casts**: casting the `ResourceDictionary` indexer's result, as in `(Style)Application.Current.Resources[key]` and `(Storyboard)Resources[key]`, threw `InvalidCastException` under AOT. `TryGetValue` with `as` returns the projected object. All launcher lookups now go through `AppResources`, and a failing lookup names the key and both types. Do not reintroduce indexer casts.
3. **COM interop in `ShellIcons`**: `[ComImport]` and `DllImport` with `MarshalAs(Interface)` (IL2050) are replaced by `LibraryImport` and one call through the `IShellItemImageFactory` vtable.
4. **CsWinRT1028**: types that implement WinRT-mapped interfaces (`IDisposable` maps to `IClosable`) and XAML data types (`Tile`) are `partial`, so the CsWinRT generator can emit their vtables.
5. **`PublishTrimmed=false`** made AOT publish fail outright. It now applies only when `PublishAot` is not set.

## Debugging a crash that `crash.log` misses

An exception that escapes an `async void` method is rethrown on the dispatcher and ends in a fail-fast (`0xC000027B`). Windows Error Reporting then names `CoreMessagingXP.dll` or `Microsoft.UI.Xaml.dll`, and nothing reaches `crash.log`. The last such crash looked like an interop problem (`E_NOINTERFACE` in the WER record) but was an `InvalidCastException` in `Dashboard.StartIntro` (fix 2 above).

To find the real exception, run the build under `cdb` from WinDbg (`winget install Microsoft.WinDbg`; `cdb.exe` is in the package's `amd64` folder). Use only the published `.pdb` as the symbol path, which keeps it fast, and print a stack at every first-chance managed exception:

```text
.sympath <publish folder>
sxe -c ".echo ===CLR===; kc 30; gc" e0434352
sxe -c2 ".echo ===FAILFAST===; kc 40; q" c000027b
g
```

`cdb -G -cf script.txt -logo cdb.log <publish folder>\Helios.Launcher.exe`, with `HELIOS_INSPECT` set. The last `===CLR===` stack before the fail-fast names the throwing method.

## Reproduce

```powershell
# vswhere.exe must be on PATH for the ILCompiler's linker lookup.
$env:PATH = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer;$env:PATH"
# Start from a clean Release output: a resources.pri left by a packaged build is reused and breaks theme resources.
Remove-Item -Recurse -Force src/Helios.Launcher/obj/x64/Release, src/Helios.Launcher/bin/x64/Release -ErrorAction SilentlyContinue
dotnet publish src/Helios.Launcher/Helios.Launcher.csproj -c Release -r win-x64 -p:Platform=x64 `
  -p:WindowsPackageType=None -p:SelfContained=true -p:WindowsAppSDKSelfContained=true `
  -p:EnableWinAppRunSupport=false -p:ProjectPriFileName=resources.pri `
  -p:PublishAot=true -p:PublishReadyToRun=false -o artifacts/aot
```

Run it headless (`$env:HELIOS_INSPECT = '<existing folder>'`) so its windows stay off-screen. A crash writes `recovery.pending` to `%LOCALAPPDATA%\HeliosLauncher`, so delete it afterwards or the next unpackaged start runs in safe mode.

CI runs the same publish in the `native-aot` job and reports the exit code and the trim/AOT warning counts in the job summary. The job builds the executable; it does not run it.

Run it headless and check `crash.log`, the Application event log, and `activation.log` for `DashboardInteractive`.

## Acceptance checks before switching the shell to AOT

1. The AOT build starts and reaches `DashboardInteractive` headless, with the palette, island, workspaces, Settings → Plugins and the app switcher each exercised through UI Automation. *Done: startup, Home and Settings → Plugins with Helios Core. Not yet exercised: palette, island, workspace editing, app switcher, Library, power menu.*
2. Packaged MSIX build with Native AOT installs, registers as the Xbox mode home, and passes the [Xbox mode compatibility](../xbox-mode-compatibility.md) checks on a physical PC.
3. Cold start, warm start, private bytes at idle Home, and palette latency measured for AOT and ReadyToRun on the same hardware, using the [performance method](../performance/README.md). Switch only if AOT is not worse on any of them.
4. Zero trim/AOT warnings remains a CI gate. The job is report-only until check 1 passes.

Until then the fallback is ReadyToRun, which is the current Release configuration (`PublishReadyToRun=true`, trimming off).
