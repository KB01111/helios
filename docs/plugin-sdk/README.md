# Writing a Helios plugin

A Helios plugin is a WebAssembly component that adds commands to the command palette and widgets to the Dynamic Bar, the Dynamic Island and workspaces. It runs inside Helios Core in a sandbox. It does not draw anything: it returns a small tree of declarative nodes, and Helios renders and animates them in its own design language.

[Helios Focus](../../plugins/focus) is the reference plugin. Start by copying it.

## What a plugin can do (API version 1)

| Export | Called when | Returns |
| --- | --- | --- |
| `init()` | Once, after the plugin is instantiated | `ok`, or an error that stops it from loading |
| `commands()` | Helios refreshes the palette | Command ids, titles and search keywords |
| `invoke(command, args)` | The user runs a command, presses a widget button, or opens a workspace that lists the command | A short message shown in the status line, or an error |
| `render(surface)` | A surface that lists the plugin becomes visible, and again after `refresh-after-ms` while it stays visible | A widget, or nothing |

Surfaces are `dynamic_bar` (compact, in the top bar), `island` (the expanded card), `workspace` (on Home, for workspaces that use the plugin) and `control_center` (reserved for the Control Center).

The host gives every plugin `log(level, message)` (rate-limited, written to `helios-core.log`) and `config-get(key)` (the manifest's `[config]` table).

The full contract is [sdk/wit/helios-plugin.wit](../../sdk/wit/helios-plugin.wit).

## Widgets

A widget is a flat list of nodes. The first node is the root; every other node names an earlier container as its parent. Containers are `column`, `row`, `list`, `card` and `expander`; leaves are `text`, `icon`, `button`, `slider`, `progress` and `notification`. Give each node a stable `key` so Helios can keep it in place between renders. Buttons and sliders carry an `action`: the id of one of your commands.

Helios Core validates every widget before the shell sees it: at most 128 nodes, parents before children and only containers as parents, values from 0 to 1, short text, actions that are valid command ids, and `notification` nodes only with the `notifications` permission. The shell never asks for renders more often than every 250 ms, and only while the surface is on screen and Helios is in front.

## The manifest

`helios-plugin.toml` sits next to `plugin.wasm`. Unknown keys are errors, so typos never silently drop a limit.

```toml
[plugin]
id = "publisher.name"        # dotted, lowercase
name = "Display name"
version = "1.0.0"            # semantic version
api_version = "1"
runtime = "wasm"
entry = "plugin.wasm"        # optional; must stay inside the folder

[permissions]                # everything defaults to off
notifications = true

[ui]
surfaces = ["dynamic_bar", "island"]

[lifecycle]
start = "on_demand"          # instantiated on first use, never at startup
suspend_during_gaming = true # refuse calls and free memory while a game is in front

[resources]
max_memory_mb = 16           # 1 to 256
execution_timeout_ms = 50    # 1 to 5000, per call, instantiation included

[integrity]
sha256 = "…"                 # optional: the module's expected hash

[config]
default_minutes = "25"
```

Editors that understand JSON Schema for TOML (for example Even Better TOML) can validate it with [sdk/schemas/helios-plugin.schema.json](../../sdk/schemas/helios-plugin.schema.json).

## Permissions and the sandbox

Each plugin has its own memory and no access to the PC. WASI is linked with nothing granted: no folders, no environment variables, no arguments, no sockets or DNS, and output that goes nowhere. Clocks and random numbers work. Every call runs with a fuel budget and a time limit from `execution_timeout_ms`, and linear memory is capped at `max_memory_mb`. A plugin that overruns is stopped mid-instruction; its instance is discarded and rebuilt on the next call. Three failures in ten minutes turn it off until the user turns it back on.

| Permission | API v1 |
| --- | --- |
| `notifications` | Available: allows `notification` nodes |
| `media_read`, `media_control`, `filesystem`, `network`, `clipboard` | Reserved: a manifest that requests one is refused until a later API version provides and enforces it |

Plugins that ship with Helios and request no permissions start enabled. Every other plugin starts off; turning it on in **Settings → Plugins** shows what it asks for, and nothing is granted until the user chooses **Allow**.

## Build, check and run

Plugins target `wasm32-wasip2`, which produces a component directly.

```powershell
rustup target add wasm32-wasip2
cd plugins/focus
cargo build --release --target wasm32-wasip2
Copy-Item target/wasm32-wasip2/release/helios_focus.wasm plugin.wasm

# From native/: the developer CLI
cargo run -p helios-cli -- validate ../plugins/focus
cargo run -p helios-cli -- run ../plugins/focus --invoke focus.start --args '{"minutes":5}' --render island
```

`helios run` hosts the plugin in-process under the same limits Helios Core uses and prints the widget JSON and resource stats (calls, fuel, peak memory, time). `helios ping` and `helios plugins` talk to a running Helios Core.

To try a plugin in Helios, copy its folder (manifest and `plugin.wasm`) into the `plugins` folder in Helios's LocalState (`%LOCALAPPDATA%\Packages\KB01111.HeliosLauncher_*\LocalState\plugins\<name>`), then open **Settings → Plugins**, select **Refresh** and turn it on.

## Other languages

Any toolchain that builds a WebAssembly component for the `helios:plugin/helios-plugin` world works, for example `componentize-py`, `jco` or TinyGo with `wit-bindgen-go`. Keep the module small: it is compiled when the plugin first loads.

## Lifecycle summary

Installed → (user enables, grants permissions) → Ready → first call instantiates → Running → game starts and `suspend_during_gaming` → Suspended (instance freed) → game ends → Ready. Disabled plugins have no instance and are never called. In safe mode, after Helios recovers from a crash, only bundled plugins load.

Not in API v1 yet: install and update from a package with rollback, signed third-party packages, plugin-scoped storage, and the reserved permissions above. See the [continuation plan](../architecture/README.md#7-continuation-plan).
