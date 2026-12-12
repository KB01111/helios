# Helios's copy of PixelPerch

Vendored from https://github.com/Rover1218/PixelPerch at commit `abbf717fc511b1b0fca2a9329a5903faab3451f5`
(2026-12-11), MIT (see `LICENSE`). Helios builds it with `cargo build --release --features helios` and ships it as its
top bar's island; see `docs/architecture/pixelperch.md` in Helios.

Left out: `docs/pictures`, `scripts/` and the Store's pictures. Kept from `package/`: what the build and tests read
(`pixelperch.msix`, `pixelperch.cer`, both `AppxManifest.xml`).

## Changes from upstream

Everything Helios-only is behind `helios::HELIOS` (`--features helios`, which turns on `store`). Without the feature
the build is upstream's, and both variants' tests pass.

- `Cargo.toml`: the `helios` feature.
- `src/helios.rs` (new): `PIXELPERCH_DATA_DIR`, Helios's windows as the desktop (`HELIOS_SHELL_PID`), and
  `helios-look.json`.
- `src/helios.rs`, `src/app.rs` (`update_hotkeys`), `src/window/hotkeys.rs` (`chord`): the keys in `HELIOS_RESERVED_KEYS`
  (Helios's shortcuts) are not registered, whatever `config.toml` says; the user is told once and the file is left
  alone.
- `src/main.rs`: the module, and a single-instance name of its own.
- `src/store.rs`: the data folder from Helios (or `PixelPerch` in the package's folder); no startup task and no
  restart registration.
- `src/app.rs`: `set_island_theme` publishes the look, and so does the start (Helios takes the file as "this copy is
  up").
- `src/window/foreground.rs`: Helios's full-screen window counts as the desktop.
- `src/config/mod.rs`: no Search key by default (Helios's Quick Access has Alt+Space, its apps drawer Ctrl+Space).
- `src/settings/window.rs` and `src/i18n/lang/*.txt`: "Updates come with Helios".
- `deny.toml` (new) and `Cargo.lock`: Helios audits these dependencies in CI; serde and serde_json are past the
  yanked and vulnerable versions upstream's lockfile had. The audit lets chrono and chrono-tz through: unmaintained,
  no successor yet.

To take a newer upstream: copy its tree over this one (keeping the list above), redo the changes, and run
`cargo test --features helios`, `cargo test` and `cargo deny check advisories sources`.
