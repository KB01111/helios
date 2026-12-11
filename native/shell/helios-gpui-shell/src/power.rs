//! Power notices: the pill above the dock says when the charger is plugged in or out and when the battery runs low,
//! which Explorer's taskbar icon would otherwise show.
//!
//! Windows broadcasts `WM_POWERBROADCAST` / `PBT_APMPOWERSTATUSCHANGE` to top-level windows when the power source or
//! the battery level changes. The window subclass in `zorder.rs` forwards it here, and the store reads the battery
//! again and decides with [`notice`] whether there is something to say.
//!
//! The same message carries brightness: once the shell window registers for `GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS`
//! ([`register_brightness`]), Windows sends `PBT_POWERSETTINGCHANGE` with the built-in panel's new level (0–100)
//! whenever it changes (the brightness keys, Settings, adaptive brightness), and the pill shows it.

use std::sync::OnceLock;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::quick::Battery;

/// `PBT_APMPOWERSTATUSCHANGE`.
const POWER_STATUS_CHANGE: u32 = 0x000A;
/// The battery levels that earn a notice on the way down, as Windows' own low and critical defaults.
pub const LOW: u8 = 20;
pub const CRITICAL: u8 = 10;

static CHANGES: OnceLock<UnboundedSender<()>> = OnceLock::new();
static BRIGHTNESS: OnceLock<UnboundedSender<u8>> = OnceLock::new();

/// `PBT_POWERSETTINGCHANGE`.
const POWER_SETTING_CHANGE: u32 = 0x8013;
/// `GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS`.
pub const MONITOR_BRIGHTNESS: u128 = 0x8ffee2c6_2d01_46be_adb9_398addc5b4ff;

/// The stream of brightness levels. Only the first caller gets one.
pub fn subscribe_brightness() -> Option<UnboundedReceiver<u8>> {
    let (sender, receiver) = unbounded();
    BRIGHTNESS.set(sender).ok().map(|()| receiver)
}

/// Reads a `POWERBROADCAST_SETTING` (its GUID, then the data length, then the data): the brightness when it is one.
pub fn brightness_from(setting: &[u8]) -> Option<u8> {
    let guid = setting.get(0..16)?;
    let data1 = u32::from_le_bytes(guid[0..4].try_into().ok()?);
    let data2 = u16::from_le_bytes(guid[4..6].try_into().ok()?);
    let data3 = u16::from_le_bytes(guid[6..8].try_into().ok()?);
    let data4 = u64::from_be_bytes(guid[8..16].try_into().ok()?);
    let id = (u128::from(data1) << 96) | (u128::from(data2) << 80) | (u128::from(data3) << 64) | u128::from(data4);
    let length = u32::from_le_bytes(setting.get(16..20)?.try_into().ok()?);
    if id != MONITOR_BRIGHTNESS || length < 4 {
        return None;
    }
    let level = u32::from_le_bytes(setting.get(20..24)?.try_into().ok()?);
    (level <= 100).then_some(level as u8)
}

/// Asks Windows to report the built-in panel's brightness to `hwnd`. Windows answers at once with the current level.
#[cfg(windows)]
pub fn register_brightness(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Power::RegisterPowerSettingNotification;
    use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_WINDOW_HANDLE;
    let guid = windows::core::GUID::from_u128(MONITOR_BRIGHTNESS);
    // SAFETY: registers our own window; the registration lives as long as the window.
    if unsafe { RegisterPowerSettingNotification(HANDLE(hwnd.0), &guid, DEVICE_NOTIFY_WINDOW_HANDLE) }.is_err() {
        eprintln!("helios-gpui-shell: brightness changes are not reported on this PC");
    }
}

/// The stream of power status changes. Only the first caller gets one.
pub fn subscribe() -> Option<UnboundedReceiver<()>> {
    let (sender, receiver) = unbounded();
    CHANGES.set(sender).ok().map(|()| receiver)
}

/// Called from the window procedure for `WM_POWERBROADCAST`; `setting` is the `POWERBROADCAST_SETTING` that a
/// `PBT_POWERSETTINGCHANGE` points at (empty otherwise).
pub fn on_power_broadcast(event: u32, setting: &[u8]) {
    if event == POWER_SETTING_CHANGE
        && let Some(level) = brightness_from(setting)
        && let Some(levels) = BRIGHTNESS.get()
    {
        let _ = levels.unbounded_send(level);
    }
    if event == POWER_STATUS_CHANGE
        && let Some(changes) = CHANGES.get()
    {
        let _ = changes.unbounded_send(());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerNotice {
    Charging(u8),
    OnBattery(u8),
    Low(u8),
    Critical(u8),
}

impl PowerNotice {
    pub fn percent(self) -> u8 {
        match self {
            Self::Charging(p) | Self::OnBattery(p) | Self::Low(p) | Self::Critical(p) => p,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Charging(_) => "Charging",
            Self::OnBattery(_) => "On battery",
            Self::Low(_) => "Battery low",
            Self::Critical(_) => "Plug in soon",
        }
    }
}

/// What to say about the change from `previous` to `current`, if anything. A PC without a battery says nothing, and
/// so does the first reading (there is no change to report yet). Unplugging an already low battery warns at once,
/// since it will never cross the level on the way down.
pub fn notice(previous: Option<Battery>, current: Option<Battery>) -> Option<PowerNotice> {
    let (previous, current) = (previous?, current?);
    if current.charging != previous.charging {
        return Some(if current.charging {
            PowerNotice::Charging(current.percent)
        } else if current.percent <= CRITICAL {
            PowerNotice::Critical(current.percent)
        } else if current.percent <= LOW {
            PowerNotice::Low(current.percent)
        } else {
            PowerNotice::OnBattery(current.percent)
        });
    }
    if current.charging {
        return None;
    }
    let crossed = |level: u8| previous.percent > level && current.percent <= level;
    if crossed(CRITICAL) {
        Some(PowerNotice::Critical(current.percent))
    } else if crossed(LOW) {
        Some(PowerNotice::Low(current.percent))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(percent: u8) -> Option<Battery> {
        Some(Battery { percent, charging: true })
    }

    fn off(percent: u8) -> Option<Battery> {
        Some(Battery { percent, charging: false })
    }

    #[test]
    fn the_charger_is_announced_both_ways() {
        assert_eq!(notice(off(50), on(50)), Some(PowerNotice::Charging(50)));
        assert_eq!(notice(on(80), off(80)), Some(PowerNotice::OnBattery(80)));
    }

    #[test]
    fn unplugging_a_low_battery_warns_at_once() {
        assert_eq!(notice(on(20), off(20)), Some(PowerNotice::Low(20)));
        assert_eq!(notice(on(9), off(9)), Some(PowerNotice::Critical(9)));
        assert_eq!(notice(off(20), off(19)), None, "already warned when it was unplugged");
    }

    #[test]
    fn low_and_critical_are_announced_once_on_the_way_down() {
        assert_eq!(notice(off(21), off(20)), Some(PowerNotice::Low(20)));
        assert_eq!(notice(off(20), off(19)), None, "already announced");
        assert_eq!(notice(off(11), off(10)), Some(PowerNotice::Critical(10)));
        assert_eq!(notice(off(25), off(8)), Some(PowerNotice::Critical(8)), "a big drop says the worse one");
        assert_eq!(notice(on(21), on(20)), None, "charging");
        assert_eq!(notice(off(18), off(22)), None, "going up");
    }

    #[test]
    fn nothing_without_a_battery_or_a_previous_reading() {
        assert_eq!(notice(None, off(5)), None);
        assert_eq!(notice(off(50), None), None);
        assert_eq!(notice(off(50), off(50)), None);
    }

    #[test]
    fn only_status_changes_are_forwarded() {
        // The only subscriber in the test binary (the shell's store is the only one in the app).
        let mut changes = subscribe().expect("first subscriber");
        assert!(subscribe().is_none(), "only the first caller gets the stream");
        on_power_broadcast(0x0004, &[]); // PBT_APMSUSPEND
        assert!(changes.try_recv().is_err(), "a suspend is not a status change");
        on_power_broadcast(POWER_STATUS_CHANGE, &[]);
        assert!(changes.try_recv().is_ok());
    }

    #[test]
    fn brightness_is_read_from_its_power_setting() {
        let mut setting = Vec::new();
        let guid = windows_guid_bytes(MONITOR_BRIGHTNESS);
        setting.extend_from_slice(&guid);
        setting.extend_from_slice(&4u32.to_le_bytes());
        setting.extend_from_slice(&65u32.to_le_bytes());
        assert_eq!(brightness_from(&setting), Some(65));
        let mut other = setting.clone();
        other[0] ^= 1;
        assert_eq!(brightness_from(&other), None, "another power setting");
        assert_eq!(brightness_from(&setting[..20]), None, "no data");
        let mut wild = setting.clone();
        wild[20] = 200;
        assert_eq!(brightness_from(&wild), None, "out of range");

        let mut levels = subscribe_brightness().expect("first subscriber");
        on_power_broadcast(POWER_SETTING_CHANGE, &setting);
        assert_eq!(levels.try_recv().ok(), Some(65));
    }

    fn windows_guid_bytes(value: u128) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&((value >> 96) as u32).to_le_bytes());
        bytes.extend_from_slice(&((value >> 80) as u16).to_le_bytes());
        bytes.extend_from_slice(&((value >> 64) as u16).to_le_bytes());
        bytes.extend_from_slice(&(value as u64).to_be_bytes());
        bytes
    }

    #[test]
    fn notices_read_as_labels_and_levels() {
        assert_eq!(PowerNotice::Critical(9).label(), "Plug in soon");
        assert_eq!(PowerNotice::Charging(42).percent(), 42);
    }
}
