//! Runs WebAssembly component plugins in a sandbox.
//!
//! Isolation and limits, per plugin:
//! - Its own `Store`: no memory or state is shared with other plugins or with the host.
//! - WASI with nothing granted: no preopened directories, no environment, no arguments, no sockets, no name
//!   lookups, and stdio that goes nowhere. Clocks and random numbers stay available.
//! - A linear-memory cap from `resources.max_memory_mb`, enforced by a `ResourceLimiter` that also records the peak.
//! - Every call (instantiation included) runs with a fuel budget and an epoch deadline derived from
//!   `resources.execution_timeout_ms`. Either one traps the guest; the host never waits on a runaway plugin.
//! - A trap poisons the instance. It is dropped and rebuilt on the next call. Three faults within ten minutes mark
//!   the plugin faulted, and it stays off until the user re-enables it.
//!
//! The epoch ticker thread runs only while a call is in progress, so idle plugins cost no CPU at all.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use helios_ipc::{CommandInfo, PluginStats, Widget};
use helios_permissions::{Capability, Grants};
use sha2::{Digest, Sha256};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter, Store, Trap};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::manifest::{Manifest, Runtime};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../../sdk/wit",
        world: "helios-plugin",
    });
}

use bindings::HeliosPlugin;
use bindings::helios::plugin::{host, ui};

const MAX_MODULE_BYTES: u64 = 16 * 1024 * 1024;
const TICK: Duration = Duration::from_millis(5);
const FUEL_PER_MS: u64 = 3_000_000;
const LOGS_PER_CALL: u32 = 20;
const FAULT_LIMIT: usize = 3;
const FAULT_WINDOW: Duration = Duration::from_secs(600);

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("cannot read the plugin module: {0}")]
    Io(#[from] std::io::Error),
    #[error("the plugin module is larger than 16 MiB")]
    ModuleTooLarge,
    #[error("the plugin module does not match the sha256 in its manifest")]
    IntegrityMismatch,
    #[error("{0} plugins are not supported by this build")]
    UnsupportedRuntime(&'static str),
    #[error("the user has not granted the permissions this plugin requests")]
    NeedsConsent,
    #[error("the module is not a valid Helios plugin: {0}")]
    InvalidModule(String),
    #[error("the plugin exceeded its {0} ms execution budget")]
    BudgetExceeded(u32),
    #[error("the plugin exceeded its {0} MiB memory limit")]
    MemoryExceeded(u32),
    #[error("the plugin crashed: {0}")]
    Trapped(String),
    #[error("the plugin failed to start: {0}")]
    InitFailed(String),
    #[error("the plugin returned an invalid widget: {0}")]
    InvalidWidget(#[from] helios_ipc::WidgetError),
    #[error("the plugin has failed repeatedly and is turned off until you re-enable it")]
    Faulted,
}

impl PluginError {
    pub fn code(&self) -> helios_ipc::ErrorCode {
        use helios_ipc::ErrorCode;
        match self {
            PluginError::BudgetExceeded(_) | PluginError::MemoryExceeded(_) => ErrorCode::BudgetExceeded,
            PluginError::NeedsConsent => ErrorCode::PermissionDenied,
            PluginError::Faulted => ErrorCode::Disabled,
            _ => ErrorCode::PluginFailed,
        }
    }
}

/// Shared engine, linker and epoch ticker. One per Helios Core process.
pub struct PluginHost {
    inner: Arc<HostInner>,
}

struct HostInner {
    engine: Engine,
    linker: Linker<State>,
    ticker: Arc<EpochTicker>,
}

impl PluginHost {
    pub fn new() -> wasmtime::Result<Self> {
        let mut config = Config::new();
        config.consume_fuel(true);
        config.epoch_interruption(true);
        config.max_wasm_stack(512 * 1024);
        config.wasm_component_model(true);
        let engine = Engine::new(&config)?;

        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
        HeliosPlugin::add_to_linker::<State, HasSelf<State>>(&mut linker, |state| state)?;

        let ticker = EpochTicker::spawn(engine.clone());
        Ok(Self { inner: Arc::new(HostInner { engine, linker, ticker }) })
    }

    /// Verifies and compiles a plugin. Nothing runs until the first call.
    pub fn load(&self, directory: &Path, manifest: Manifest, grants: Grants) -> Result<Plugin, PluginError> {
        if manifest.runtime != Runtime::Wasm {
            return Err(PluginError::UnsupportedRuntime(manifest.runtime.as_str()));
        }
        if !grants.is_complete() {
            return Err(PluginError::NeedsConsent);
        }
        let path = directory.join(&manifest.entry);
        if std::fs::metadata(&path)?.len() > MAX_MODULE_BYTES {
            return Err(PluginError::ModuleTooLarge);
        }
        let bytes = std::fs::read(&path)?;
        if let Some(expected) = &manifest.sha256 {
            let actual: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
            if &actual != expected {
                return Err(PluginError::IntegrityMismatch);
            }
        }
        let component = Component::new(&self.inner.engine, &bytes)
            .map_err(|error| PluginError::InvalidModule(error.to_string()))?;
        Ok(Plugin {
            host: self.inner.clone(),
            manifest,
            grants,
            component,
            instance: None,
            stats: PluginStats::default(),
            faults: VecDeque::new(),
        })
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        self.inner.ticker.shutdown();
    }
}

/// Per-store state the host functions see.
struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: Limits,
    plugin: String,
    config: BTreeMap<String, String>,
    logs_left: u32,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

impl host::Host for State {
    fn log(&mut self, level: host::LogLevel, message: String) {
        if self.logs_left == 0 {
            return;
        }
        self.logs_left -= 1;
        let message: String = message.chars().take(1024).collect();
        let plugin = self.plugin.as_str();
        match level {
            host::LogLevel::Trace => tracing::trace!(plugin, "{message}"),
            host::LogLevel::Debug => tracing::debug!(plugin, "{message}"),
            host::LogLevel::Info => tracing::info!(plugin, "{message}"),
            host::LogLevel::Warn => tracing::warn!(plugin, "{message}"),
            host::LogLevel::Error => tracing::error!(plugin, "{message}"),
        }
    }

    fn config_get(&mut self, key: String) -> Option<String> {
        self.config.get(&key).cloned()
    }
}

impl ui::Host for State {}

struct Limits {
    max_memory: usize,
    peak: usize,
    denied: bool,
}

impl ResourceLimiter for Limits {
    fn memory_growing(&mut self, _current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool> {
        let allowed = desired <= self.max_memory && maximum.is_none_or(|max| desired <= max);
        if allowed {
            self.peak = self.peak.max(desired);
        } else {
            self.denied = true;
        }
        Ok(allowed)
    }

    fn table_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        Ok(desired <= 20_000)
    }

    fn instances(&self) -> usize {
        64
    }

    fn tables(&self) -> usize {
        64
    }

    fn memories(&self) -> usize {
        8
    }
}

struct Instance {
    store: Store<State>,
    bindings: HeliosPlugin,
}

/// A loaded plugin. Not thread-safe: Helios Core keeps each one behind its own lock.
pub struct Plugin {
    host: Arc<HostInner>,
    manifest: Manifest,
    grants: Grants,
    component: Component,
    instance: Option<Instance>,
    stats: PluginStats,
    faults: VecDeque<Instant>,
}

impl Plugin {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn grants(&self) -> &Grants {
        &self.grants
    }

    pub fn stats(&self) -> &PluginStats {
        &self.stats
    }

    pub fn is_running(&self) -> bool {
        self.instance.is_some()
    }

    pub fn is_faulted(&self) -> bool {
        self.faults.len() >= FAULT_LIMIT
    }

    /// Drops the instance and its memory. The next call starts it again.
    pub fn stop(&mut self) {
        self.instance = None;
    }

    /// Clears the fault history after the user re-enables the plugin.
    pub fn reset_faults(&mut self) {
        self.faults.clear();
    }

    pub fn commands(&mut self) -> Result<Vec<CommandInfo>, PluginError> {
        let id = self.manifest.id.clone();
        let commands = self.call(|bindings, store| bindings.helios_plugin_plugin().call_commands(store))?;
        Ok(commands
            .into_iter()
            .filter(|command| helios_ipc::is_valid_id(&command.id) && command.title.len() <= 128)
            .take(64)
            .map(|command| CommandInfo {
                plugin: id.clone(),
                id: command.id,
                title: command.title,
                keywords: command.keywords.into_iter().take(16).filter(|word| word.len() <= 32).collect(),
            })
            .collect())
    }

    pub fn invoke(&mut self, command: &str, args: &str) -> Result<String, PluginError> {
        let result = self.call(|bindings, store| bindings.helios_plugin_plugin().call_invoke(store, command, args))?;
        result.map(|message| message.chars().take(512).collect()).map_err(PluginError::Trapped)
    }

    pub fn render(&mut self, surface: &str) -> Result<Option<Widget>, PluginError> {
        let Some(widget) = self.call(|bindings, store| bindings.helios_plugin_plugin().call_render(store, surface))?
        else {
            return Ok(None);
        };
        let widget = convert(widget).validate(self.grants.check(Capability::Notifications).is_ok())?;
        Ok(Some(widget))
    }

    fn call<R>(
        &mut self,
        f: impl FnOnce(&HeliosPlugin, &mut Store<State>) -> wasmtime::Result<R>,
    ) -> Result<R, PluginError> {
        self.forget_old_faults();
        if self.is_faulted() {
            return Err(PluginError::Faulted);
        }
        let _ticking = self.host.ticker.begin();
        let started = Instant::now();
        let result = self.ensure_instance().and_then(|()| {
            let instance = self.instance.as_mut().expect("instance exists after ensure_instance");
            arm(&mut instance.store, self.manifest.execution_timeout_ms);
            let result = f(&instance.bindings, &mut instance.store);
            record(&mut self.stats, &instance.store, self.manifest.execution_timeout_ms);
            result.map_err(|error| classify(error, &instance.store, &self.manifest, false))
        });
        self.stats.calls += 1;
        self.stats.total_call_micros += started.elapsed().as_micros() as u64;
        if result.is_err() {
            self.stats.failures += 1;
            // A trapped instance cannot be re-entered safely. Start fresh next time.
            self.instance = None;
            self.faults.push_back(Instant::now());
        }
        result
    }

    fn ensure_instance(&mut self) -> Result<(), PluginError> {
        if self.instance.is_some() {
            return Ok(());
        }
        let wasi = WasiCtxBuilder::new().allow_tcp(false).allow_udp(false).allow_ip_name_lookup(false).build();
        let state = State {
            wasi,
            table: ResourceTable::new(),
            limits: Limits { max_memory: self.manifest.max_memory_mb as usize * 1024 * 1024, peak: 0, denied: false },
            plugin: self.manifest.id.clone(),
            config: self.manifest.config.clone(),
            logs_left: LOGS_PER_CALL,
        };
        let mut store = Store::new(&self.host.engine, state);
        store.limiter(|state| &mut state.limits);
        arm(&mut store, self.manifest.execution_timeout_ms);
        let bindings = HeliosPlugin::instantiate(&mut store, &self.component, &self.host.linker)
            .map_err(|error| classify(error, &store, &self.manifest, true))?;
        let init = bindings.helios_plugin_plugin().call_init(&mut store);
        record(&mut self.stats, &store, self.manifest.execution_timeout_ms);
        init.map_err(|error| classify(error, &store, &self.manifest, false))?.map_err(PluginError::InitFailed)?;
        self.stats.instantiations += 1;
        self.instance = Some(Instance { store, bindings });
        Ok(())
    }

    fn forget_old_faults(&mut self) {
        while self.faults.front().is_some_and(|fault| fault.elapsed() > FAULT_WINDOW) {
            self.faults.pop_front();
        }
    }
}

fn classify(error: wasmtime::Error, store: &Store<State>, manifest: &Manifest, instantiating: bool) -> PluginError {
    if store.data().limits.denied {
        return PluginError::MemoryExceeded(manifest.max_memory_mb);
    }
    match error.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel | Trap::Interrupt) => PluginError::BudgetExceeded(manifest.execution_timeout_ms),
        Some(trap) => PluginError::Trapped(trap.to_string()),
        // Linking fails before any guest code runs when the module imports something the host does not provide.
        None if instantiating => PluginError::InvalidModule(format!("{error:#}")),
        None => PluginError::Trapped(format!("{error:#}")),
    }
}

fn fuel_budget(timeout_ms: u32) -> u64 {
    u64::from(timeout_ms) * FUEL_PER_MS
}

/// Gives the store a fresh fuel budget and deadline for one call.
fn arm(store: &mut Store<State>, timeout_ms: u32) {
    // Both only fail when fuel or epochs are disabled in the engine config, which `PluginHost::new` enables.
    let _ = store.set_fuel(fuel_budget(timeout_ms));
    let ticks = u64::from(timeout_ms).div_ceil(TICK.as_millis() as u64) + 1;
    store.set_epoch_deadline(ticks);
    store.epoch_deadline_trap();
    store.data_mut().logs_left = LOGS_PER_CALL;
}

fn record(stats: &mut PluginStats, store: &Store<State>, timeout_ms: u32) {
    let left = store.get_fuel().unwrap_or(0);
    stats.fuel_consumed += fuel_budget(timeout_ms).saturating_sub(left);
    stats.peak_memory_bytes = stats.peak_memory_bytes.max(store.data().limits.peak as u64);
}

fn convert(widget: ui::Widget) -> Widget {
    Widget {
        title: widget.title,
        refresh_after_ms: widget.refresh_after_ms,
        nodes: widget
            .nodes
            .into_iter()
            .map(|node| helios_ipc::Node {
                kind: match node.kind {
                    ui::NodeKind::Column => helios_ipc::NodeKind::Column,
                    ui::NodeKind::Row => helios_ipc::NodeKind::Row,
                    ui::NodeKind::Text => helios_ipc::NodeKind::Text,
                    ui::NodeKind::Icon => helios_ipc::NodeKind::Icon,
                    ui::NodeKind::Button => helios_ipc::NodeKind::Button,
                    ui::NodeKind::Slider => helios_ipc::NodeKind::Slider,
                    ui::NodeKind::Progress => helios_ipc::NodeKind::Progress,
                    ui::NodeKind::List => helios_ipc::NodeKind::List,
                    ui::NodeKind::Card => helios_ipc::NodeKind::Card,
                    ui::NodeKind::Expander => helios_ipc::NodeKind::Expander,
                    ui::NodeKind::Notification => helios_ipc::NodeKind::Notification,
                },
                parent: node.parent,
                key: node.key,
                text: node.text,
                icon: node.icon,
                value: node.value,
                action: node.action,
                emphasis: match node.emphasis {
                    ui::Emphasis::Normal => helios_ipc::Emphasis::Normal,
                    ui::Emphasis::Muted => helios_ipc::Emphasis::Muted,
                    ui::Emphasis::Strong => helios_ipc::Emphasis::Strong,
                    ui::Emphasis::Accent => helios_ipc::Emphasis::Accent,
                },
            })
            .collect(),
    }
}

/// Advances the engine epoch every few milliseconds, but only while at least one call is running.
struct EpochTicker {
    state: Mutex<TickerState>,
    wake: Condvar,
}

#[derive(Default)]
struct TickerState {
    active: usize,
    shutdown: bool,
}

struct Ticking(Arc<EpochTicker>);

impl Drop for Ticking {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active -= 1;
    }
}

impl EpochTicker {
    fn spawn(engine: Engine) -> Arc<EpochTicker> {
        let ticker = Arc::new(EpochTicker { state: Mutex::default(), wake: Condvar::new() });
        let weak: Weak<EpochTicker> = Arc::downgrade(&ticker);
        std::thread::Builder::new()
            .name("helios-plugin-epoch".into())
            .spawn(move || {
                loop {
                    let Some(ticker) = weak.upgrade() else { return };
                    {
                        let mut state = ticker.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        while state.active == 0 && !state.shutdown {
                            state = ticker.wake.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
                        }
                        if state.shutdown {
                            return;
                        }
                    }
                    drop(ticker);
                    std::thread::sleep(TICK);
                    engine.increment_epoch();
                }
            })
            .expect("spawn the plugin epoch thread");
        ticker
    }

    fn begin(self: &Arc<Self>) -> Ticking {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active += 1;
        self.wake.notify_one();
        Ticking(self.clone())
    }

    fn shutdown(&self) {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).shutdown = true;
        self.wake.notify_all();
    }
}
