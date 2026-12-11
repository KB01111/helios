//! Wi-Fi for the Control Center: the networks in range, connecting to a known one, and the radio.
//!
//! The list and connect use the Native Wifi API (`wlanapi`). Since Windows 11 24H2 the list needs location access for
//! desktop apps; without it Windows refuses (`ERROR_ACCESS_DENIED`), and the Control Center says so and offers
//! Windows' own network list instead. Networks without a saved profile (a new password, a captive portal) are always
//! joined through Windows' list, which owns credentials; Helios never asks for a password itself.

/// One network in range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub ssid: String,
    /// 0–100.
    pub signal: u8,
    pub secured: bool,
    pub connected: bool,
    /// The saved profile to connect with; `None` for a network Windows has not joined before.
    pub profile: Option<String>,
    /// The adapter that sees it (its interface GUID): a profile name belongs to one adapter.
    pub adapter: u128,
}

/// What a read of the network list found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    Networks(Vec<Network>),
    /// No Wi-Fi adapter.
    NoAdapter,
    /// Windows wants location access before it lists networks.
    Denied,
    Failed(u32),
}

/// One entry per name: the connected one, else the one with a profile, else the strongest. Hidden networks (no
/// name, or a name of only NUL bytes) are left out; a name of spaces is a real name and stays. Sorted connected
/// first, then known, then by signal.
pub fn merge(raw: impl IntoIterator<Item = Network>) -> Vec<Network> {
    let mut networks: Vec<Network> = Vec::new();
    for network in raw.into_iter().filter(|n| !n.ssid.chars().all(|c| c == '\0')) {
        match networks.iter_mut().find(|n| n.ssid == network.ssid) {
            Some(existing) => {
                let rank = |n: &Network| (n.connected, n.profile.is_some(), n.signal);
                if rank(&network) > rank(existing) {
                    *existing = network;
                }
            }
            None => networks.push(network),
        }
    }
    networks.sort_by(|a, b| {
        (b.connected, b.profile.is_some(), b.signal)
            .cmp(&(a.connected, a.profile.is_some(), a.signal))
            .then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
    });
    networks
}

/// Bars to draw for a signal: 1–3.
pub fn bars(signal: u8) -> u8 {
    match signal {
        67.. => 3,
        34..=66 => 2,
        _ => 1,
    }
}

/// An SSID's bytes as text (UTF-8, as Windows shows them).
pub fn ssid_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::NetworkManagement::WiFi::{
        WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE,
        WLAN_AVAILABLE_NETWORK_LIST, WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST,
        WlanCloseHandle, WlanConnect, WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList, WlanOpenHandle,
        WlanScan, dot11_BSS_type_any, wlan_connection_mode_profile,
    };
    use windows::core::{GUID, HSTRING, PCWSTR};

    use super::{Network, Scan, merge, ssid_text};

    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_NOT_FOUND: u32 = 1168;

    struct Client(HANDLE);

    impl Drop for Client {
        fn drop(&mut self) {
            // SAFETY: closes the handle opened in `open`.
            unsafe {
                WlanCloseHandle(self.0, None);
            }
        }
    }

    fn open() -> Result<Client, u32> {
        let (mut version, mut handle) = (0u32, HANDLE::default());
        // SAFETY: plain out-parameters.
        let error = unsafe { WlanOpenHandle(2, None, &mut version, &mut handle) };
        if error == 0 { Ok(Client(handle)) } else { Err(error) }
    }

    fn interfaces(client: &Client) -> Result<Vec<GUID>, u32> {
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        // SAFETY: the list is allocated by wlanapi and freed below.
        unsafe {
            let error = WlanEnumInterfaces(client.0, None, &mut list);
            if error != 0 {
                return Err(error);
            }
            let count = (*list).dwNumberOfItems as usize;
            let first = std::ptr::addr_of!((*list).InterfaceInfo) as *const WLAN_INTERFACE_INFO;
            let guids = (0..count).map(|i| (*first.add(i)).InterfaceGuid).collect();
            WlanFreeMemory(list as *const _);
            Ok(guids)
        }
    }

    fn wide(text: &[u16]) -> String {
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        String::from_utf16_lossy(&text[..end])
    }

    /// The networks in range. `rescan` asks the adapter to scan first (the answer comes from its last scan either
    /// way; a fresh one lands a few seconds later).
    pub fn networks(rescan: bool) -> Scan {
        let client = match open() {
            Ok(client) => client,
            Err(error) => return Scan::Failed(error),
        };
        let interfaces = match interfaces(&client) {
            Ok(list) if list.is_empty() => return Scan::NoAdapter,
            Ok(list) => list,
            Err(error) => return Scan::Failed(error),
        };
        let mut raw = Vec::new();
        let mut denied = false;
        let mut read = false;
        let mut failure = 0;
        for guid in &interfaces {
            // SAFETY: the list is allocated by wlanapi and freed below; entries are read inside its count.
            unsafe {
                if rescan {
                    WlanScan(client.0, guid, None, None, None);
                }
                let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
                let error = WlanGetAvailableNetworkList(client.0, guid, 0, None, &mut list);
                if error == ERROR_ACCESS_DENIED {
                    denied = true;
                    continue;
                }
                if error != 0 || list.is_null() {
                    failure = if error != 0 { error } else { failure };
                    continue;
                }
                read = true;
                let count = (*list).dwNumberOfItems as usize;
                let first = std::ptr::addr_of!((*list).Network) as *const WLAN_AVAILABLE_NETWORK;
                for index in 0..count {
                    let entry = &*first.add(index);
                    let length = (entry.dot11Ssid.uSSIDLength as usize).min(32);
                    let profile = wide(&entry.strProfileName);
                    raw.push(Network {
                        ssid: ssid_text(&entry.dot11Ssid.ucSSID[..length]),
                        signal: entry.wlanSignalQuality.min(100) as u8,
                        secured: entry.bSecurityEnabled.as_bool(),
                        connected: entry.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                        profile: (entry.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 && !profile.is_empty())
                            .then_some(profile),
                        adapter: guid.to_u128(),
                    });
                }
                WlanFreeMemory(list as *const _);
            }
        }
        // An empty list is an answer only when some adapter gave one.
        if raw.is_empty() && denied {
            Scan::Denied
        } else if !read && failure != 0 {
            Scan::Failed(failure)
        } else {
            Scan::Networks(merge(raw))
        }
    }

    /// Connects `adapter` with its saved profile `profile`. Windows reports the result through its own
    /// notifications; the Control Center reads the list again.
    pub fn connect(profile: &str, adapter: u128) -> Result<(), u32> {
        let client = open()?;
        let profile = HSTRING::from(profile);
        let parameters = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(profile.as_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_any,
            dwFlags: 0,
        };
        // Only the adapter that listed the network: another adapter's profile of the same name may be another network.
        let Some(guid) = interfaces(&client)?.into_iter().find(|guid| guid.to_u128() == adapter) else {
            return Err(ERROR_NOT_FOUND);
        };
        // SAFETY: parameters and the profile name outlive the call.
        match unsafe { WlanConnect(client.0, &guid, &parameters, None) } {
            0 => Ok(()),
            error => Err(error),
        }
    }

    fn radio() -> Option<Radio> {
        if Radio::RequestAccessAsync().ok()?.join().ok()? != RadioAccessStatus::Allowed {
            return None;
        }
        let radios = Radio::GetRadiosAsync().ok()?.join().ok()?;
        radios.into_iter().find(|radio| radio.Kind().is_ok_and(|kind| kind == RadioKind::WiFi))
    }

    /// Whether the Wi-Fi radio is on; `None` without one.
    pub fn radio_on() -> Option<bool> {
        Some(radio()?.State().ok()? == RadioState::On)
    }

    /// Turns the radio on or off; the confirmed state, or `None` when Windows refused.
    pub fn set_radio(on: bool) -> Option<bool> {
        let radio = radio()?;
        let wanted = if on { RadioState::On } else { RadioState::Off };
        if radio.SetStateAsync(wanted).ok()?.join().ok()? != RadioAccessStatus::Allowed {
            return None;
        }
        for _ in 0..20 {
            if radio.State().ok()? == wanted {
                return Some(on);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        None
    }

    /// The name of the connection Windows uses for the internet (a Wi-Fi network's profile, or the Ethernet name),
    /// which needs no location access.
    pub fn connection_name() -> Option<String> {
        let profile = windows::Networking::Connectivity::NetworkInformation::GetInternetConnectionProfile().ok()?;
        let name = profile.ProfileName().ok()?.to_string();
        (!name.is_empty()).then_some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(ssid: &str, signal: u8, connected: bool, known: bool) -> Network {
        Network { ssid: ssid.into(), signal, secured: true, connected, profile: known.then(|| ssid.into()), adapter: 1 }
    }

    #[test]
    fn networks_merge_by_name_and_sort_connected_known_then_strong() {
        let merged = merge([
            network("Cafe", 90, false, false),
            network("Home", 40, true, true),
            network("Home", 80, false, true),
            network("Office", 60, false, true),
            network("", 99, false, false),
            network("\0\0\0", 98, false, false),
            network("cafe", 10, false, false),
            network("  ", 5, false, false),
        ]);
        let names: Vec<(&str, u8)> = merged.iter().map(|n| (n.ssid.as_str(), n.signal)).collect();
        assert_eq!(names, [("Home", 40), ("Office", 60), ("Cafe", 90), ("cafe", 10), ("  ", 5)]);
    }

    #[test]
    fn signal_reads_as_bars() {
        assert_eq!((bars(0), bars(33), bars(34), bars(66), bars(67), bars(100)), (1, 1, 2, 2, 3, 3));
        assert_eq!(ssid_text(b"Caf\xc3\xa9"), "Café");
    }

    #[cfg(windows)]
    #[test]
    fn reading_the_network_list_never_panics() {
        // Read-only, without a scan: a CI runner has no adapter; this PC may need location access.
        let scan = networks(false);
        eprintln!("wifi: {scan:?}; connection: {:?}; radio: {:?}", connection_name(), radio_on());
    }
}
