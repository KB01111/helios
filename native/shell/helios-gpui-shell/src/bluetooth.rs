//! Paired Bluetooth devices for the Control Center: their names and whether they are connected, and connect or
//! disconnect for audio devices (headphones, speakers, headsets).
//!
//! Windows has no public "connect this paired device" call. Mice, keyboards and controllers connect themselves when
//! they wake. Audio devices are the ones a person switches by hand, and for those the Bluetooth audio driver answers
//! the kernel-streaming one-shot properties (`KSPROPSETID_BtAudio`: reconnect, disconnect) on the device's audio
//! filter, which is what Windows' own Quick Settings does. Helios finds that filter from the audio endpoints that
//! share the device's container ID. Pairing, removing and everything else stays in Settings.

/// One paired device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub connected: bool,
    /// The container ID (lowercase, no braces) that ties the device's endpoints together.
    pub container: String,
    /// Has audio endpoints, so Helios can connect and disconnect it.
    pub audio: bool,
}

/// A GUID in any of Windows' spellings (`{ABC…}`, `abc…`) as lowercase without braces.
pub fn normalize_guid(text: &str) -> String {
    text.trim().trim_start_matches('{').trim_end_matches('}').to_ascii_lowercase()
}

/// One row per container (a dual-mode device enumerates as both classic and LE: connected if either is), connected
/// first, then by name. Devices without a name are left out.
pub fn merge(devices: Vec<Device>) -> Vec<Device> {
    let mut merged: Vec<Device> = Vec::new();
    for device in devices.into_iter().filter(|d| !d.name.trim().is_empty()) {
        match merged.iter_mut().find(|known| !known.container.is_empty() && known.container == device.container) {
            Some(known) => {
                known.connected |= device.connected;
                known.audio |= device.audio;
            }
            None => merged.push(device),
        }
    }
    merged
        .sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    merged
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::collections::HashSet;

    use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
    use windows::Foundation::IPropertyValue;
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_ContainerId;
    use windows::Win32::Media::Audio::{
        DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_UNPLUGGED, IDeviceTopology, IMMDevice, IMMDeviceEnumerator,
        IPart, MMDeviceEnumerator, eAll,
    };
    use windows::Win32::Media::KernelStreaming::{
        IKsControl, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0, KSPROPERTY_ONESHOT_DISCONNECT,
        KSPROPERTY_ONESHOT_RECONNECT, KSPROPERTY_TYPE_GET, KSPROPSETID_BtAudio,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ,
    };
    use windows::core::{HSTRING, Interface, PCWSTR};
    use windows_collections::IIterable;

    use super::{Device, merge, normalize_guid};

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

    /// The audio filter behind an endpoint (the endpoint's first connector leads to it), as a kernel-streaming control.
    fn audio_filter(devices: &IMMDeviceEnumerator, endpoint: &IMMDevice) -> Option<IKsControl> {
        // SAFETY: COM calls on owned interfaces; the device ID string is freed after use.
        unsafe {
            let topology = endpoint.Activate::<IDeviceTopology>(CLSCTX_ALL, None).ok()?;
            let other = topology.GetConnector(0).ok()?.GetConnectedTo().ok()?;
            let filter = other.cast::<IPart>().ok()?.GetTopologyObject().ok()?;
            let id = filter.GetDeviceId().ok()?;
            let device = devices.GetDevice(PCWSTR(id.0));
            CoTaskMemFree(Some(id.0 as *const _));
            device.ok()?.Activate::<IKsControl>(CLSCTX_ALL, None).ok()
        }
    }

    fn container_of(endpoint: &IMMDevice) -> Option<String> {
        // SAFETY: reads one property from the endpoint's store.
        unsafe {
            let value = endpoint.OpenPropertyStore(STGM_READ).ok()?.GetValue(&PKEY_Device_ContainerId).ok()?;
            let text = normalize_guid(&value.to_string());
            (!text.is_empty()).then_some(text)
        }
    }

    /// Every audio endpoint (playing or unplugged, output or input) with its container.
    fn endpoints(devices: &IMMDeviceEnumerator) -> Vec<(String, IMMDevice)> {
        // SAFETY: enumerates endpoints; indices stay inside the count.
        unsafe {
            let Ok(collection) =
                devices.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0))
            else {
                return Vec::new();
            };
            let count = collection.GetCount().unwrap_or(0);
            (0..count.min(64))
                .filter_map(|index| {
                    let endpoint = collection.Item(index).ok()?;
                    Some((container_of(&endpoint)?, endpoint))
                })
                .collect()
        }
    }

    fn enumerator() -> Option<IMMDeviceEnumerator> {
        // SAFETY: plain COM activation.
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() }
    }

    /// Paired Bluetooth devices are device nodes under these enumerators (classic and Low Energy).
    const NODES: &str =
        r#"System.Devices.DeviceInstanceId:~<"BTHENUM\DEV_" OR System.Devices.DeviceInstanceId:~<"BTHLE\DEV_""#;
    const NODE_CONTAINER: &str = "System.Devices.ContainerId";
    const CONNECTED: &str = "System.Devices.Connected";

    fn properties(keys: &[&str]) -> IIterable<HSTRING> {
        keys.iter().map(|key| HSTRING::from(*key)).collect::<Vec<_>>().into()
    }

    fn read_value(info: &DeviceInformation, key: &str) -> Option<IPropertyValue> {
        info.Properties().ok()?.Lookup(&HSTRING::from(key)).ok()?.cast::<IPropertyValue>().ok()
    }

    /// Whether the device behind a container is connected, from the container's own property.
    fn container_connected(container: &str) -> bool {
        DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties(
            &HSTRING::from(format!("{{{container}}}")),
            &properties(&[CONNECTED]),
            DeviceInformationKind::DeviceContainer,
        )
        .and_then(|op| op.join())
        .ok()
        .and_then(|info| read_value(&info, CONNECTED))
        .and_then(|value| value.GetBoolean().ok())
        .unwrap_or(false)
    }

    /// The paired devices, connected first. Empty without Bluetooth.
    ///
    /// Read from Plug and Play, not from Bluetooth's association endpoints: an endpoint query (or watcher) reports
    /// nothing until Bluetooth's ~30 s inquiry ends, while the device nodes and their containers answer at once.
    pub fn devices() -> Vec<Device> {
        with_mta(|| {
            let audio: HashSet<String> = enumerator()
                .map(|devices| endpoints(&devices).into_iter().map(|(container, _)| container).collect())
                .unwrap_or_default();
            let Ok(nodes) = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
                &HSTRING::from(NODES),
                &properties(&[NODE_CONTAINER]),
                DeviceInformationKind::Device,
            )
            .and_then(|op| op.join()) else {
                return Vec::new();
            };
            let list = nodes
                .into_iter()
                .filter_map(|info| {
                    let name = info.Name().ok()?.to_string();
                    let container = read_value(&info, NODE_CONTAINER)
                        .and_then(|v| v.GetGuid().ok())
                        .map(|guid| normalize_guid(&format!("{guid:?}")))?;
                    let audio = audio.contains(&container);
                    Some(Device { name, connected: false, container, audio })
                })
                .collect();
            let mut merged = merge(list);
            for device in &mut merged {
                device.connected = container_connected(&device.container);
            }
            merge(merged)
        })
    }

    /// Connects (`true`) or disconnects an audio device by its container. `false` when no endpoint answered.
    pub fn set_connected(container: &str, connect: bool) -> bool {
        with_mta(|| {
            let Some(devices) = enumerator() else { return false };
            let property = KSIDENTIFIER {
                Anonymous: KSIDENTIFIER_0 {
                    Anonymous: KSIDENTIFIER_0_0 {
                        Set: KSPROPSETID_BtAudio,
                        Id: if connect { KSPROPERTY_ONESHOT_RECONNECT.0 } else { KSPROPERTY_ONESHOT_DISCONNECT.0 }
                            as u32,
                        Flags: KSPROPERTY_TYPE_GET,
                    },
                },
            };
            // A device has an output and often a hands-free input on the same filter; ask each filter once.
            let mut asked = Vec::new();
            let mut answered = false;
            for (_, endpoint) in endpoints(&devices).into_iter().filter(|(c, _)| c == container) {
                let Some(filter) = audio_filter(&devices, &endpoint) else { continue };
                if asked.iter().any(|known: &IKsControl| known.as_raw() == filter.as_raw()) {
                    continue;
                }
                let mut returned = 0u32;
                // SAFETY: a property request with no payload, as the Bluetooth audio driver expects.
                let result = unsafe {
                    filter.KsProperty(
                        &property,
                        size_of::<KSIDENTIFIER>() as u32,
                        std::ptr::null_mut(),
                        0,
                        &mut returned,
                    )
                };
                answered |= result.is_ok();
                asked.push(filter);
            }
            answered
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, connected: bool, container: &str, audio: bool) -> Device {
        Device { name: name.into(), connected, container: container.into(), audio }
    }

    #[test]
    fn guids_compare_in_any_spelling() {
        assert_eq!(normalize_guid("{ABCDEF01-2345-6789-ABCD-EF0123456789}"), "abcdef01-2345-6789-abcd-ef0123456789");
        assert_eq!(normalize_guid(" abcdef01-2345-6789-abcd-ef0123456789 "), "abcdef01-2345-6789-abcd-ef0123456789");
    }

    #[test]
    fn dual_mode_devices_merge_and_connected_come_first() {
        let merged = merge(vec![
            device("Mouse", false, "a", false),
            device("Buds", false, "b", true),
            device("Buds", true, "b", false),
            device("", true, "c", false),
            device("Keyboard", false, "", false),
        ]);
        let names: Vec<&str> = merged.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Buds", "Keyboard", "Mouse"]);
        assert!(merged[0].connected && merged[0].audio);
    }

    #[cfg(windows)]
    #[test]
    fn reads_the_paired_devices_on_this_pc() {
        // Read-only: never connects or disconnects.
        let started = std::time::Instant::now();
        let devices = devices();
        eprintln!("read in {:?}", started.elapsed());
        for device in devices {
            eprintln!(
                "{} connected={} audio={} container={}",
                device.name, device.connected, device.audio, device.container
            );
        }
    }
}
