//! VPN status for the Wi-Fi panel: the VPN connections that are up. Windows' own VPN connections are PPP adapters
//! named after the connection; WireGuard, OpenVPN and the commercial clients add tunnel or virtual adapters, told
//! apart from Hyper-V switches and IPv6 transition tunnels by their type and driver description.

const PPP: u32 = 23;
const TUNNEL: u32 = 131;
const ETHERNET: u32 = 6;
const PROP_VIRTUAL: u32 = 53;

/// Driver descriptions of VPN clients' adapters (lowercase).
const VPN_DRIVERS: &[&str] = &[
    "vpn",
    "wireguard",
    "wintun",
    "openvpn",
    "tap-windows",
    "tailscale",
    "zerotier",
    "nordlynx",
    "anyconnect",
    "fortinet",
    "pangp",
    "globalprotect",
    "juniper",
    "pulse secure",
    "sonicwall",
    "openconnect",
];

/// IPv6 transition tunnels, which are always there and are not VPNs.
const TRANSITION: &[&str] = &["teredo", "6to4", "isatap", "ip-https", "iphttps"];

/// Whether an adapter of this type and driver description carries a VPN.
pub fn is_vpn(if_type: u32, description: &str) -> bool {
    let description = description.to_lowercase();
    let named = VPN_DRIVERS.iter().any(|name| description.contains(name));
    match if_type {
        PPP => true,
        TUNNEL => !TRANSITION.iter().any(|name| description.contains(name)),
        ETHERNET | PROP_VIRTUAL => named,
        _ => named,
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::AF_UNSPEC;

    use super::is_vpn;

    /// The names of the VPN connections that are up (as Windows names their adapters).
    pub fn connected() -> Vec<String> {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size = 16 * 1024u32;
        let mut buffer: Vec<u64> = Vec::new();
        for _ in 0..3 {
            buffer = vec![0u64; (size as usize).div_ceil(8)];
            // SAFETY: the buffer is at least `size` bytes and 8-byte aligned.
            let result = unsafe {
                GetAdaptersAddresses(
                    u32::from(AF_UNSPEC.0),
                    flags,
                    None,
                    Some(buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                    &mut size,
                )
            };
            if result == NO_ERROR.0 {
                break;
            }
            if result != ERROR_BUFFER_OVERFLOW.0 {
                return Vec::new();
            }
            buffer.clear();
        }
        if buffer.is_empty() {
            return Vec::new();
        }
        let mut names = Vec::new();
        let mut next = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: walks the linked list GetAdaptersAddresses wrote into `buffer`, which outlives the walk.
        unsafe {
            while let Some(adapter) = next.as_ref() {
                let description = adapter.Description.to_string().unwrap_or_default();
                if adapter.OperStatus == IfOperStatusUp
                    && !adapter.FirstUnicastAddress.is_null()
                    && is_vpn(adapter.IfType, &description)
                {
                    let name = adapter.FriendlyName.to_string().unwrap_or_default();
                    names.push(if name.trim().is_empty() { description } else { name });
                }
                next = adapter.Next;
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpn_adapters_are_told_apart() {
        assert!(is_vpn(PPP, "WAN Miniport (IKEv2)"), "Windows' own VPN connections");
        assert!(is_vpn(PROP_VIRTUAL, "WireGuard Tunnel"));
        assert!(is_vpn(ETHERNET, "TAP-Windows Adapter V9"));
        assert!(is_vpn(TUNNEL, "Tailscale Tunnel"));
        assert!(!is_vpn(TUNNEL, "Microsoft Teredo Tunneling Adapter"));
        assert!(!is_vpn(ETHERNET, "Hyper-V Virtual Ethernet Adapter"));
        assert!(!is_vpn(71, "Intel(R) Wi-Fi 6E AX211 160MHz"));
    }

    #[cfg(windows)]
    #[test]
    fn reads_vpns_on_this_pc() {
        eprintln!("vpns: {:?}", connected());
    }
}
