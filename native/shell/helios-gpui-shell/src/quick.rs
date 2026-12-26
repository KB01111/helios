//! The system side of the Control Center: the default speaker's volume and mute, the Bluetooth radio, the battery,
//! the built-in display's brightness, and G-Helper (the ASUS laptop control app) when it is installed.
//!
//! Every call here may block (COM, WinRT, WMI), so the Control Center runs them on background threads and keeps
//! the last known values for painting. The pure rules at the top are what the tests cover.

use std::path::{Path, PathBuf};
#[cfg(any(windows, test))]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Number of segments in a Control Center slider. Each segment is a step of 1/20 (5 %).
pub const SEGMENTS: usize = 20;

/// The value a click on segment `index` (0-based) sets.
pub fn segment_value(index: usize) -> f32 {
    ((index + 1) as f32 / SEGMENTS as f32).clamp(0., 1.)
}

/// How many segments are lit for `value` (0–1), rounding to the nearest step so 5 % lights one segment.
pub fn lit_segments(value: f32) -> usize {
    ((value.clamp(0., 1.) * SEGMENTS as f32).round() as usize).min(SEGMENTS)
}

/// A change to the default speaker's volume or mute, pushed by Core Audio the moment it happens (keyboard volume
/// keys, the Windows mixer, another app or Helios itself).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeChange {
    pub volume: f32,
    pub muted: bool,
    /// A silent initial reading or a Control Center write, neither of which should echo in the OSD.
    pub from_helios: bool,
}

#[cfg(any(windows, test))]
pub enum VolumeUpdate {
    Live(VolumeChange),
    Baseline { change: VolumeChange, live_seen: Arc<AtomicBool> },
}

#[cfg(any(windows, test))]
impl VolumeUpdate {
    pub fn current(self) -> Option<VolumeChange> {
        match self {
            Self::Live(change) => Some(change),
            // Check at delivery: a callback can race both the read and the enqueue of the baseline.
            Self::Baseline { change, live_seen } => (!live_seen.load(Ordering::Acquire)).then_some(change),
        }
    }
}

/// The event context Helios passes with its own volume writes, so its watcher can tell them apart.
pub const HELIOS_AUDIO_CONTEXT: u128 = 0x6b1f_0e52_8f0a_4d0c_9a51_4e8e_3c1d_2a77;

/// A speaker, headset or other output Windows can play to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    /// The endpoint id (`{0.0.0.00000000}.{…}`), stable across restarts.
    pub id: String,
    pub name: String,
    /// The default device for apps (the console role).
    pub default: bool,
}

/// The default device first, then the rest by name, so the list reads the same each time it opens.
pub fn sort_outputs(devices: &mut [OutputDevice]) {
    devices.sort_by(|a, b| b.default.cmp(&a.default).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
}

/// Windows-reported current desktop source mode, not a measured frame rate or a physical monitor count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMode {
    pub name: String,
    pub primary: bool,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: Option<u32>,
}

impl DisplayMode {
    pub fn from_report(name: &[u16], primary: bool, width: u32, height: u32, hz: u32) -> Option<Self> {
        let end = name.iter().position(|&c| c == 0)?;
        if end == 0 || width == 0 || height == 0 {
            return None;
        }
        let name = String::from_utf16_lossy(&name[..end]);
        Some(Self { name, primary, width, height, refresh_hz: (hz > 1).then_some(hz) })
    }

    pub fn label(&self) -> String {
        let name = self.name.strip_prefix(r"\\.\DISPLAY").filter(|n| !n.is_empty());
        let name = name.map_or_else(|| self.name.clone(), |n| format!("Display {n}"));
        if self.primary { format!("{name} · Primary") } else { name }
    }

    pub fn description(&self) -> String {
        let resolution = format!("{} × {}", self.width, self.height);
        self.refresh_hz.map_or_else(|| format!("{resolution} · Hz unavailable"), |hz| format!("{resolution} · {hz} Hz"))
    }
}

/// The primary desktop source first, then stable source-name order.
pub fn sort_display_modes(modes: &mut [DisplayMode]) {
    modes.sort_by(|a, b| b.primary.cmp(&a.primary).then_with(|| a.name.cmp(&b.name)));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

/// Reads `SYSTEM_POWER_STATUS` fields: no battery (flag 128) or an unknown level (255) reads as none.
pub fn battery_from(flag: u8, percent: u8, ac_line: u8) -> Option<Battery> {
    if flag == 255 || flag & 128 != 0 || percent > 100 {
        return None;
    }
    Some(Battery { percent, charging: ac_line == 1 || flag & 8 != 0 })
}

/// Whether `path` is G-Helper's executable (`GHelper.exe`, any case).
pub fn is_g_helper(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("GHelper.exe"))
}

/// Where G-Helper usually lives: it is a portable app, so the folders people unzip it into.
pub fn g_helper_candidates(home: &Path, local: &Path, roaming: &Path, program_files: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for base in [local, roaming, program_files] {
        candidates.push(base.join("GHelper").join("GHelper.exe"));
        candidates.push(base.join("G-Helper").join("GHelper.exe"));
    }
    for folder in ["Downloads", "Desktop", "Documents", "Apps", "Tools"] {
        candidates.push(home.join(folder).join("GHelper.exe"));
        candidates.push(home.join(folder).join("GHelper").join("GHelper.exe"));
    }
    candidates
}

/// Serializes a read-modify-write mute toggle under `lock` so two concurrent toggles always observe each other's
/// writes and produce two changes instead of racing on the same initial state.
fn toggle_serialized<E>(
    lock: &std::sync::Mutex<()>,
    read: impl FnOnce() -> Result<bool, E>,
    write: impl FnOnce(bool) -> Result<(), E>,
) -> Result<bool, E> {
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let next = !read()?;
    write(next)?;
    Ok(next)
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICE_MIRRORING_DRIVER, DISPLAY_DEVICE_PRIMARY_DEVICE,
        DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsW,
    };
    use windows::Win32::Media::Audio::Endpoints::{
        IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
    };
    use windows::Win32::Media::Audio::{
        AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDevice,
        IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eCapture,
        eCommunications, eConsole, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::Com::{CoTaskMemFree, STGM_READ};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::core::{GUID, HSTRING, PCWSTR, PWSTR, implement};

    use super::{
        Arc, AtomicBool, Battery, DisplayMode, HELIOS_AUDIO_CONTEXT, Ordering, OutputDevice, VolumeChange,
        VolumeUpdate, battery_from, g_helper_candidates, is_g_helper, sort_display_modes, sort_outputs,
    };

    const CONTEXT: GUID = GUID::from_u128(HELIOS_AUDIO_CONTEXT);
    /// Serializes Core Audio mute/volume writes and read-modify-write mute toggles across background workers.
    static AUDIO_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Read-only current mode query adapted from WinRust's attached/current mode pattern.
    /// HuhDept/WinRust, add12935f1c4b4f7d405cd7da0ca944e11c37f74,
    /// plugins/rust-settings/src/display/mod.rs (MIT OR Apache-2.0). No mode-changing or installer code.
    /// In a duplicated display setup, Windows may report one desktop source driving several panels.
    pub fn display_modes() -> Vec<DisplayMode> {
        let mut modes = Vec::new();
        // Bound enumeration; normal systems have far fewer desktop sources. Detached/mirror drivers are ignored.
        for index in 0..64 {
            let mut device = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            // SAFETY: the initialized structure is valid writable memory; NULL enumerates display adapters.
            if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut device, 0) }.as_bool() {
                break;
            }
            if !device.StateFlags.contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP)
                || device.StateFlags.contains(DISPLAY_DEVICE_MIRRORING_DRIVER)
                || device.DeviceName[0] == 0
                || !device.DeviceName.contains(&0)
            {
                continue;
            }
            let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            // SAFETY: DeviceName is NUL terminated; DEVMODEW is initialized and sized for the query.
            if unsafe { EnumDisplaySettingsW(PCWSTR(device.DeviceName.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) }
                .as_bool()
                && let Some(display) = DisplayMode::from_report(
                    &device.DeviceName,
                    device.StateFlags.contains(DISPLAY_DEVICE_PRIMARY_DEVICE),
                    mode.dmPelsWidth,
                    mode.dmPelsHeight,
                    mode.dmDisplayFrequency,
                )
            {
                modes.push(display);
            }
        }
        sort_display_modes(&mut modes);
        modes
    }

    /// Runs `work` on this (worker) thread inside the multithreaded apartment.
    fn with_mta<T>(work: impl FnOnce() -> T) -> T {
        // SAFETY: balanced with CoUninitialize when initialization succeeded.
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        let result = work();
        if initialized {
            // SAFETY: matches the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
        result
    }

    fn endpoint() -> windows::core::Result<IAudioEndpointVolume> {
        // SAFETY: plain COM activation of the default render endpoint.
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Audio {
        pub volume: f32,
        pub muted: bool,
    }

    /// The default speaker's volume (0–1) and mute state; `None` when there is no output device.
    pub fn audio() -> Option<Audio> {
        with_mta(|| read_audio(&endpoint().ok()?))
    }

    fn read_audio(endpoint: &IAudioEndpointVolume) -> Option<Audio> {
        // SAFETY: getters on a live interface.
        unsafe {
            Some(Audio {
                volume: endpoint.GetMasterVolumeLevelScalar().ok()?,
                muted: endpoint.GetMute().ok()?.as_bool(),
            })
        }
    }

    pub fn set_volume(volume: f32) -> Option<Audio> {
        let _guard = AUDIO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        with_mta(|| {
            let endpoint = endpoint().ok()?;
            // SAFETY: as above; CONTEXT tags our own writes so the volume OSD ignores them.
            unsafe {
                let _ = endpoint.SetMasterVolumeLevelScalar(volume.clamp(0., 1.), &CONTEXT);
                if volume > 0. {
                    let _ = endpoint.SetMute(false, &CONTEXT);
                }
            }
            read_audio(&endpoint)
        })
    }

    /// Reads and flips the default speaker's mute state under [`AUDIO_LOCK`], returning the confirmed [`Audio`] state.
    pub fn toggle_muted_audio() -> Option<Audio> {
        with_mta(|| {
            let endpoint = endpoint().ok()?;
            // SAFETY: getters/setters on a live COM interface inside MTA.
            toggle_muted_with(
                || unsafe { Ok(endpoint.GetMute().map_err(|_| ())?.as_bool()) },
                |muted| unsafe { endpoint.SetMute(muted, &CONTEXT).map_err(|_| ()) },
            )
            .ok()?;
            read_audio(&endpoint)
        })
    }

    pub(super) fn toggle_muted_with<E>(
        read: impl FnOnce() -> Result<bool, E>,
        write: impl FnOnce(bool) -> Result<(), E>,
    ) -> Result<bool, E> {
        super::toggle_serialized(&AUDIO_LOCK, read, write)
    }

    /// Reads and flips the default speaker's mute state under [`AUDIO_LOCK`], returning the new mute state or an
    /// error message when no audio endpoint is available.
    pub fn toggle_muted() -> Result<bool, String> {
        with_mta(|| {
            let endpoint = endpoint().map_err(|error| format!("no default speaker ({error})"))?;
            // SAFETY: getters/setters on a live COM interface inside MTA.
            toggle_muted_with(
                || unsafe { Ok(endpoint.GetMute().map_err(|error| error.to_string())?.as_bool()) },
                |muted| unsafe { endpoint.SetMute(muted, &CONTEXT).map_err(|error| error.to_string()) },
            )
        })
    }

    #[implement(IAudioEndpointVolumeCallback)]
    struct VolumeCallback {
        changes: futures::channel::mpsc::UnboundedSender<VolumeUpdate>,
        live_seen: Arc<AtomicBool>,
        events: std::sync::mpsc::Sender<AudioEvent>,
    }

    impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
        fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
            // SAFETY: Core Audio passes a valid notification for the duration of the call (or null).
            if let Some(data) = unsafe { data.as_ref() } {
                self.live_seen.store(true, Ordering::Release);
                let change = VolumeChange {
                    volume: data.fMasterVolume.clamp(0., 1.),
                    muted: data.bMuted.as_bool(),
                    from_helios: data.guidEventContext == CONTEXT,
                };
                if self.changes.unbounded_send(VolumeUpdate::Live(change)).is_err() {
                    let _ = self.events.send(AudioEvent::Shutdown);
                }
            }
            Ok(())
        }
    }

    enum AudioEvent {
        DefaultChanged,
        Shutdown,
    }

    /// Wakes the watcher when the default speaker changes (headphones plugged in, a new default in Settings).
    #[implement(IMMNotificationClient)]
    struct DeviceCallback {
        default_changed: std::sync::mpsc::Sender<AudioEvent>,
    }

    impl IMMNotificationClient_Impl for DeviceCallback_Impl {
        fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
            Ok(())
        }
        fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
            Ok(())
        }
        fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
            Ok(())
        }
        fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> windows::core::Result<()> {
            if flow == eRender && role == eConsole {
                let _ = self.default_changed.send(AudioEvent::DefaultChanged);
            }
            Ok(())
        }
        fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
            Ok(())
        }
    }

    /// Keeps the Core Audio volume watcher alive. Dropping it wakes the worker so it unregisters its COM callbacks
    /// and exits cleanly.
    pub struct AudioWatcher {
        events: std::sync::mpsc::Sender<AudioEvent>,
        #[cfg(test)]
        pub(crate) thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for AudioWatcher {
        fn drop(&mut self) {
            let _ = self.events.send(AudioEvent::Shutdown);
        }
    }

    #[cfg(test)]
    impl AudioWatcher {
        pub(crate) fn join(mut self) {
            let _ = self.events.send(AudioEvent::Shutdown);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// Pushes every volume or mute change of the default speaker into `changes`, following the default device as it
    /// moves. Exits and unregisters all COM callbacks promptly when the returned handle is dropped or `changes` closes.
    pub fn watch_audio(changes: futures::channel::mpsc::UnboundedSender<VolumeUpdate>) -> Option<AudioWatcher> {
        let (events_tx, device_events) = std::sync::mpsc::channel::<AudioEvent>();
        let worker_events = events_tx.clone();
        let spawned = std::thread::Builder::new().name("helios-shell-audio".into()).spawn(move || {
            with_mta(|| {
                // SAFETY: plain COM activation; the callback object outlives its registration (unregistered below).
                let devices: IMMDeviceEnumerator =
                    match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
                        Ok(devices) => devices,
                        Err(_) => return,
                    };
                let device_callback: IMMNotificationClient =
                    DeviceCallback { default_changed: worker_events.clone() }.into();
                // SAFETY: as above.
                let device_registered =
                    unsafe { devices.RegisterEndpointNotificationCallback(&device_callback).is_ok() };
                let mut initial = true;
                loop {
                    if changes.is_closed() {
                        break;
                    }
                    let live_seen = Arc::new(AtomicBool::new(false));
                    let callback: IAudioEndpointVolumeCallback = VolumeCallback {
                        changes: changes.clone(),
                        live_seen: live_seen.clone(),
                        events: worker_events.clone(),
                    }
                    .into();
                    let registered = endpoint().ok().filter(|endpoint| {
                        // SAFETY: registers a live callback; balanced by the unregister call below.
                        unsafe { endpoint.RegisterControlChangeNotify(&callback).is_ok() }
                    });
                    if let Some(audio) = registered.as_ref().and_then(read_audio)
                        && changes
                            .unbounded_send(VolumeUpdate::Baseline {
                                change: VolumeChange {
                                    volume: audio.volume,
                                    muted: audio.muted,
                                    // Seed the status icon silently. Later output changes still show the OSD.
                                    from_helios: initial,
                                },
                                live_seen,
                            })
                            .is_err()
                    {
                        if let Some(endpoint) = registered {
                            // SAFETY: unregisters the callback registered above on every exit path.
                            let _ = unsafe { endpoint.UnregisterControlChangeNotify(&callback) };
                        }
                        break;
                    }
                    initial = false;
                    // Wait for a default-device change or shutdown, periodically rechecking `changes.is_closed()`.
                    let shutdown = loop {
                        if changes.is_closed() {
                            break true;
                        }
                        match device_events.recv_timeout(std::time::Duration::from_millis(500)) {
                            Ok(AudioEvent::DefaultChanged) => {
                                // Coalesce bursty changes (several roles) while staying responsive to Shutdown.
                                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
                                let mut stop = false;
                                while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) {
                                    match device_events.recv_timeout(remaining) {
                                        Ok(AudioEvent::Shutdown)
                                        | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                            stop = true;
                                            break;
                                        }
                                        Ok(AudioEvent::DefaultChanged) => continue,
                                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                                    }
                                }
                                break stop || changes.is_closed();
                            }
                            Ok(AudioEvent::Shutdown) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                break true;
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        }
                    };
                    if let Some(endpoint) = registered {
                        // SAFETY: unregisters the callback registered above on every exit path.
                        let _ = unsafe { endpoint.UnregisterControlChangeNotify(&callback) };
                    }
                    if shutdown {
                        break;
                    }
                }
                if device_registered {
                    // SAFETY: balances the registration above.
                    let _ = unsafe { devices.UnregisterEndpointNotificationCallback(&device_callback) };
                }
            })
        });
        match spawned {
            Ok(_handle) => Some(AudioWatcher {
                events: events_tx,
                #[cfg(test)]
                thread: Some(_handle),
            }),
            Err(error) => {
                eprintln!("helios-gpui-shell: volume watcher unavailable ({error})");
                None
            }
        }
    }

    fn devices() -> windows::core::Result<IMMDeviceEnumerator> {
        // SAFETY: plain COM activation.
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
    }

    fn device_id(device: &IMMDevice) -> Option<String> {
        // SAFETY: the id string is ours to free.
        unsafe {
            let id = device.GetId().ok()?;
            let text = id.to_string().ok();
            CoTaskMemFree(Some(id.0 as *const _));
            text
        }
    }

    fn device_name(device: &IMMDevice) -> Option<String> {
        // SAFETY: reads one property from the device's store.
        unsafe {
            let store = device.OpenPropertyStore(STGM_READ).ok()?;
            let value = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
            let name = value.to_string();
            (!name.is_empty()).then_some(name)
        }
    }

    /// The active outputs, default first.
    pub fn output_devices() -> Vec<OutputDevice> {
        with_mta(|| {
            let Ok(devices) = devices() else { return Vec::new() };
            // SAFETY: enumerates active render endpoints.
            let default =
                unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }.ok().and_then(|d| device_id(&d));
            let Ok(collection) = (unsafe { devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }) else {
                return Vec::new();
            };
            let count = unsafe { collection.GetCount() }.unwrap_or(0);
            let mut outputs: Vec<OutputDevice> = (0..count.min(32))
                .filter_map(|index| {
                    // SAFETY: an index inside the collection's count.
                    let device = unsafe { collection.Item(index) }.ok()?;
                    let id = device_id(&device)?;
                    let name = device_name(&device).unwrap_or_else(|| "Audio device".into());
                    Some(OutputDevice { default: default.as_deref() == Some(id.as_str()), id, name })
                })
                .collect();
            sort_outputs(&mut outputs);
            outputs
        })
    }

    /// Windows' own (undocumented, stable since Windows 7) interface for choosing the default endpoint, as the sound
    /// flyout and Settings use it. Only `SetDefaultEndpoint` is called; the slots before it keep the vtable in order.
    mod policy_config {
        #![allow(non_snake_case)]
        use windows::Win32::Foundation::PROPERTYKEY;
        use windows::Win32::Media::Audio::ERole;
        use windows::core::{HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR, interface};

        #[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
        pub unsafe trait IPolicyConfig: IUnknown {
            fn GetMixFormat(&self, device: PCWSTR, format: *mut *mut core::ffi::c_void) -> HRESULT;
            fn GetDeviceFormat(&self, device: PCWSTR, default: i32, format: *mut *mut core::ffi::c_void) -> HRESULT;
            fn ResetDeviceFormat(&self, device: PCWSTR) -> HRESULT;
            fn SetDeviceFormat(
                &self,
                device: PCWSTR,
                endpoint: *mut core::ffi::c_void,
                mix: *mut core::ffi::c_void,
            ) -> HRESULT;
            fn GetProcessingPeriod(&self, device: PCWSTR, default: i32, period: *mut i64, minimum: *mut i64)
            -> HRESULT;
            fn SetProcessingPeriod(&self, device: PCWSTR, period: *mut i64) -> HRESULT;
            fn GetShareMode(&self, device: PCWSTR, mode: *mut core::ffi::c_void) -> HRESULT;
            fn SetShareMode(&self, device: PCWSTR, mode: *mut core::ffi::c_void) -> HRESULT;
            fn GetPropertyValue(
                &self,
                device: PCWSTR,
                fx_store: i32,
                key: *const PROPERTYKEY,
                value: *mut core::ffi::c_void,
            ) -> HRESULT;
            fn SetPropertyValue(
                &self,
                device: PCWSTR,
                fx_store: i32,
                key: *const PROPERTYKEY,
                value: *mut core::ffi::c_void,
            ) -> HRESULT;
            fn SetDefaultEndpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
            fn SetEndpointVisibility(&self, device: PCWSTR, visible: i32) -> HRESULT;
        }

        /// # Safety
        /// `device` must be a NUL-terminated endpoint id.
        pub unsafe fn set_default(policy: &IPolicyConfig, device: PCWSTR, role: ERole) -> HRESULT {
            // SAFETY: the caller passes a valid id; the policy object is live.
            unsafe { policy.SetDefaultEndpoint(device, role) }
        }
    }
    use policy_config::IPolicyConfig;

    const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

    /// Makes `id` the default output for every role, as choosing it in Windows' sound flyout does. `false` when
    /// Windows refused or the interface is missing (the Control Center then sends you to Sound settings).
    pub fn set_default_output(id: &str) -> bool {
        with_mta(|| {
            // SAFETY: COM activation of Windows' policy object, then calls with a live, NUL-terminated id.
            unsafe {
                let Ok(policy) = CoCreateInstance::<_, IPolicyConfig>(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) else {
                    return false;
                };
                let id = HSTRING::from(id);
                [eConsole, eMultimedia, eCommunications]
                    .into_iter()
                    .all(|role| policy_config::set_default(&policy, PCWSTR(id.as_ptr()), role).is_ok())
            }
        })
    }

    /// The default microphones' mute states: the console one (most apps) and the communications one (calls), each
    /// once when they are the same device.
    fn microphone_states(devices: &IMMDeviceEnumerator, set: Option<bool>) -> Vec<bool> {
        let mut seen = Vec::new();
        let mut states = Vec::new();
        for role in [eConsole, eCommunications] {
            // SAFETY: activation, a setter and a getter on the default capture endpoints.
            unsafe {
                let Ok(mic) = devices.GetDefaultAudioEndpoint(eCapture, role) else { continue };
                let id = mic.GetId().ok().and_then(|id| id.to_string().ok());
                if id.is_some() && seen.contains(&id) {
                    continue;
                }
                seen.push(id);
                let Ok(volume) = mic.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else { continue };
                if let Some(muted) = set {
                    let _ = volume.SetMute(muted, &CONTEXT);
                }
                if let Ok(muted) = volume.GetMute() {
                    states.push(muted.as_bool());
                }
            }
        }
        states
    }

    /// Whether the default microphone is muted: true only when every default microphone (console and
    /// communications) is. `None` when there is none.
    pub fn microphone_muted() -> Option<bool> {
        with_mta(|| {
            let states = microphone_states(&devices().ok()?, None);
            (!states.is_empty()).then(|| states.iter().all(|&muted| muted))
        })
    }

    /// Mutes or unmutes the default microphone (and the default communications one, which calls use). Returns the
    /// confirmed state, read back the way [`microphone_muted`] reads it: muted only when both are.
    pub fn set_microphone_muted(muted: bool) -> Option<bool> {
        with_mta(|| {
            let states = microphone_states(&devices().ok()?, Some(muted));
            (!states.is_empty()).then(|| states.iter().all(|&muted| muted))
        })
    }

    fn bluetooth_radio() -> Option<Radio> {
        if Radio::RequestAccessAsync().ok()?.join().ok()? != RadioAccessStatus::Allowed {
            return None;
        }
        let radios = Radio::GetRadiosAsync().ok()?.join().ok()?;
        radios.into_iter().find(|radio| radio.Kind().is_ok_and(|kind| kind == RadioKind::Bluetooth))
    }

    /// Whether the Bluetooth radio is on; `None` when the PC has none (or Windows will not let us see it).
    pub fn bluetooth() -> Option<bool> {
        with_mta(|| Some(bluetooth_radio()?.State().ok()? == RadioState::On))
    }

    /// Returns the requested state once confirmed, or `None` on failure or timeout.
    pub fn set_bluetooth(on: bool) -> Option<bool> {
        with_mta(|| {
            let radio = bluetooth_radio()?;
            let requested = if on { RadioState::On } else { RadioState::Off };
            if radio.SetStateAsync(requested).ok()?.join().ok()? != RadioAccessStatus::Allowed {
                return None;
            }
            // Allowed means Windows accepted the request. The radio can still be transitioning.
            for attempt in 0..=20 {
                if attempt > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                if radio.State().ok()? == requested {
                    return Some(on);
                }
            }
            None
        })
    }

    pub fn battery() -> Option<Battery> {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: fills a caller-owned struct.
        unsafe { GetSystemPowerStatus(&mut status).ok()? };
        battery_from(status.BatteryFlag, status.BatteryLifePercent, status.ACLineStatus)
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// The built-in panel's brightness (0–100) through WMI; `None` on desktops and external-only displays.
    pub fn brightness() -> Option<u8> {
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness -ErrorAction Stop | Select-Object -First 1).CurrentBrightness",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        String::from_utf8_lossy(&output.stdout).trim().parse::<u8>().ok().filter(|v| *v <= 100)
    }

    pub fn set_brightness(percent: u8) {
        let script = format!(
            "Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods | Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{{Timeout=1; Brightness={}}} | Out-Null",
            percent.min(100)
        );
        let _ = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    fn running_g_helper() -> Option<PathBuf> {
        // SAFETY: a process snapshot walked with a correctly sized entry; handles are closed.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut found = None;
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            while more {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("GHelper.exe")
                    && let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID)
                {
                    let mut buffer = [0u16; 1024];
                    let mut length = buffer.len() as u32;
                    let ok = QueryFullProcessImageNameW(
                        process,
                        PROCESS_NAME_WIN32,
                        PWSTR(buffer.as_mut_ptr()),
                        &mut length,
                    );
                    let _ = CloseHandle(process);
                    if ok.is_ok() {
                        found = Some(PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize])));
                        break;
                    }
                }
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
            found
        }
    }

    /// Finds G-Helper: the running copy first, then a Start menu entry that points at it, then the usual folders.
    pub fn find_g_helper(shortcut_targets: &[String]) -> Option<PathBuf> {
        if let Some(path) = running_g_helper() {
            return Some(path);
        }
        if let Some(target) = shortcut_targets.iter().map(PathBuf::from).find(|p| is_g_helper(p) && p.is_file()) {
            return Some(target);
        }
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let home = var("USERPROFILE")?;
        let local = var("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
        let roaming = var("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
        let program_files = var("ProgramFiles").unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        g_helper_candidates(&home, &local, &roaming, &program_files).into_iter().find(|p| p.is_file())
    }

    /// Opens G-Helper's window. Started from its own folder, a new copy tells a running one (even an elevated one
    /// started at sign-in) to exit and shows its settings, so this works whether or not it is in the tray.
    pub fn open_g_helper(path: &Path) -> std::io::Result<()> {
        crate::win32::shell_open(path, None, None, path.parent())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn reading_outputs_and_the_microphone_never_fails() {
        // Read-only: lists what this PC has (a CI runner may have nothing) without changing any device.
        let outputs = output_devices();
        assert!(outputs.iter().filter(|d| d.default).count() <= 1);
        assert!(outputs.iter().all(|d| !d.id.is_empty() && !d.name.is_empty()));
        eprintln!(
            "outputs: {:?}; microphone muted: {:?}",
            outputs.iter().map(|d| (&d.name, d.default)).collect::<Vec<_>>(),
            microphone_muted()
        );
    }

    #[test]
    fn display_mode_labels_and_unknown_refresh_are_honest() {
        let name: Vec<_> = r"\\.\DISPLAY2".encode_utf16().chain([0]).collect();
        let mode = DisplayMode::from_report(&name, true, 2560, 1440, 240).unwrap();
        assert_eq!(mode.label(), "Display 2 · Primary");
        assert_eq!(mode.description(), "2560 × 1440 · 240 Hz");
        for hz in [0, 1] {
            let mode = DisplayMode::from_report(&name, false, 1920, 1080, hz).unwrap();
            assert_eq!(mode.description(), "1920 × 1080 · Hz unavailable");
            assert_eq!(mode.refresh_hz, None);
        }
        assert!(DisplayMode::from_report(&name, false, 0, 1080, 60).is_none());
        assert!(DisplayMode::from_report(&name, false, 1920, 0, 60).is_none());
        assert!(DisplayMode::from_report(&[1, 2], false, 1920, 1080, 60).is_none());
        assert!(DisplayMode::from_report(&[0], false, 1920, 1080, 60).is_none());
    }

    #[test]
    fn primary_display_appears_first() {
        let reported = |name: &str, primary| {
            DisplayMode::from_report(&name.encode_utf16().chain([0]).collect::<Vec<_>>(), primary, 1920, 1080, 60)
                .unwrap()
        };
        let mut modes = vec![reported("three", false), reported("two", true), reported("one", false)];
        sort_display_modes(&mut modes);
        assert_eq!(modes.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["two", "one", "three"]);
    }

    #[cfg(windows)]
    #[test]
    fn reads_current_display_modes_without_changing_system_settings() {
        // A headless runner may report no active source.
        assert!(display_modes().iter().all(|m| m.width > 0 && m.height > 0 && !m.name.is_empty()));
    }

    #[test]
    fn outputs_list_the_default_first_then_by_name() {
        let device = |name: &str, default| OutputDevice { id: name.into(), name: name.into(), default };
        let mut list = vec![device("speakers", false), device("Headset", true), device("Monitor", false)];
        sort_outputs(&mut list);
        let names: Vec<&str> = list.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Headset", "Monitor", "speakers"]);
    }

    #[test]
    fn segments_step_in_fives() {
        assert_eq!(segment_value(0), 0.05);
        assert_eq!(segment_value(SEGMENTS - 1), 1.0);
        assert_eq!(lit_segments(0.0), 0);
        assert_eq!(lit_segments(0.05), 1);
        assert_eq!(lit_segments(0.52), 10);
        assert_eq!(lit_segments(1.4), SEGMENTS);
        for index in 0..SEGMENTS {
            assert_eq!(lit_segments(segment_value(index)), index + 1);
        }
    }

    #[test]
    fn battery_status_is_read_carefully() {
        assert_eq!(battery_from(1, 80, 0), Some(Battery { percent: 80, charging: false }));
        assert_eq!(battery_from(8, 40, 1), Some(Battery { percent: 40, charging: true }));
        assert_eq!(battery_from(128, 255, 1), None, "no system battery");
        assert_eq!(battery_from(255, 255, 255), None, "unknown status");
        assert_eq!(battery_from(0, 255, 1), None, "unknown level");
    }

    #[test]
    fn g_helper_is_found_by_file_name() {
        assert!(is_g_helper(Path::new(r"C:\Users\me\Downloads\GHelper.exe")));
        assert!(is_g_helper(Path::new(r"D:\tools\ghelper.EXE")));
        assert!(!is_g_helper(Path::new(r"C:\Program Files\Helper\Helper.exe")));
        let candidates = g_helper_candidates(Path::new("H"), Path::new("L"), Path::new("R"), Path::new("P"));
        assert!(candidates.contains(&Path::new("H").join("Downloads").join("GHelper.exe")));
        assert!(candidates.contains(&Path::new("L").join("GHelper").join("GHelper.exe")));
        assert!(candidates.iter().all(|p| is_g_helper(p)));
    }
    #[cfg(windows)]
    #[test]
    fn concurrent_mute_toggles_serialize_and_produce_two_changes() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Barrier};

        let muted = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let (muted, barrier) = (muted.clone(), barrier.clone());
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                imp::toggle_muted_with::<&str>(
                    || {
                        let current = muted.load(Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(15));
                        Ok(current)
                    },
                    |next| {
                        muted.store(next, Ordering::SeqCst);
                        Ok(())
                    },
                )
            }));
        }
        let mut results: Vec<bool> = handles.into_iter().map(|h| h.join().unwrap().unwrap()).collect();
        results.sort();
        assert_eq!(results, vec![false, true]);
        assert!(!muted.load(Ordering::SeqCst), "two toggles return to the original state");

        let failed = imp::toggle_muted_with(|| Err("no audio endpoint"), |_| Ok(()));
        assert_eq!(failed, Err("no audio endpoint"));
    }

    #[test]
    fn live_notification_supersedes_only_its_own_baseline() {
        let change = VolumeChange { volume: 0.3, muted: false, from_helios: true };
        let live_seen = Arc::new(AtomicBool::new(false));
        let baseline = || VolumeUpdate::Baseline { change, live_seen: live_seen.clone() };
        assert_eq!(baseline().current(), Some(change));

        let pending = baseline();
        live_seen.store(true, Ordering::Release);
        let live = VolumeChange { volume: 0.8, from_helios: false, ..change };
        assert_eq!(VolumeUpdate::Live(live).current(), Some(live));
        assert_eq!(pending.current(), None);
        assert_eq!(baseline().current(), None);
        assert_eq!(VolumeUpdate::Baseline { change, live_seen: Arc::default() }.current(), Some(change));
    }

    #[cfg(windows)]
    #[test]
    fn audio_watcher_exits_promptly_on_shutdown_and_closed_receiver() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let watcher = watch_audio(tx).expect("audio watcher spawns");
        let start = std::time::Instant::now();
        watcher.join();
        assert!(start.elapsed() < std::time::Duration::from_secs(2));

        let (tx, rx) = futures::channel::mpsc::unbounded();
        let mut watcher = watch_audio(tx).expect("audio watcher spawns");
        drop(rx);
        let thread = watcher.thread.take().unwrap();
        let start = std::time::Instant::now();
        thread.join().unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
    }
}
