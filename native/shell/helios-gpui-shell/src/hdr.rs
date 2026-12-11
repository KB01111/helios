//! HDR on the PC's displays, through the documented DisplayConfig API: the same switch as Settings > Display > HDR.
//! Windows composes the shell's SDR interface at the SDR content brightness in HDR mode, so the shell looks the same
//! either way; HDR matters for the games and videos it launches. Mirrors the hub's `HdrDisplay`.

/// What the active displays support and use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// Active displays that can show HDR.
    pub capable: usize,
    /// Of those, the ones in HDR now.
    pub on: usize,
}

impl State {
    pub fn supported(self) -> bool {
        self.capable > 0
    }

    /// Every HDR-capable display is in HDR.
    pub fn all_on(self) -> bool {
        self.capable > 0 && self.on >= self.capable
    }

    /// The tile's state line.
    pub fn describe(self) -> &'static str {
        match (self.capable, self.on) {
            (0, _) => "Not supported",
            (_, 0) => "Off",
            (capable, on) if on >= capable => "On",
            _ => "On for some displays",
        }
    }
}

#[cfg(windows)]
pub use imp::{read, set};

#[cfg(not(windows))]
pub fn read() -> State {
    State::default()
}

#[cfg(not(windows))]
pub fn set(_enabled: bool) -> usize {
    0
}

#[cfg(windows)]
mod imp {
    use super::State;
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_PATH_INFO, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID};

    /// DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2 and _SET_HDR_STATE (Windows 11 24H2), newer than the
    /// `windows` crate's metadata.
    const GET_ADVANCED_COLOR_INFO_2: i32 = 15;
    const SET_HDR_STATE: i32 = 16;
    const HDR_SUPPORTED: u32 = 1 << 4;
    const HDR_USER_ENABLED: u32 = 1 << 5;
    const COLOR_MODE_HDR: u32 = 2;

    #[repr(C)]
    struct AdvancedColorInfo2 {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        value: u32,
        color_encoding: u32,
        bits_per_color_channel: u32,
        active_color_mode: u32,
    }

    #[repr(C)]
    struct SetHdrState {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        value: u32,
    }

    fn header<T>(kind: i32, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(kind),
            size: std::mem::size_of::<T>() as u32,
            adapterId: adapter,
            id,
        }
    }

    /// The active display targets (adapter, target id), each once.
    fn targets() -> Vec<(LUID, u32)> {
        let mut targets: Vec<(LUID, u32)> = Vec::new();
        // The configuration can change between the two calls (a display plugged in); retry once on that.
        for _ in 0..2 {
            let (mut path_count, mut mode_count) = (0u32, 0u32);
            // SAFETY: both out-pointers are valid for the call.
            if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count) }
                != ERROR_SUCCESS
            {
                return targets;
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            // SAFETY: the arrays hold the counts passed with them.
            let result = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut path_count,
                    paths.as_mut_ptr(),
                    &mut mode_count,
                    modes.as_mut_ptr(),
                    None,
                )
            };
            if result == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if result != ERROR_SUCCESS {
                return targets;
            }
            for path in paths.iter().take(path_count as usize) {
                let target = (path.targetInfo.adapterId, path.targetInfo.id);
                if !targets
                    .iter()
                    .any(|t| t.0.LowPart == target.0.LowPart && t.0.HighPart == target.0.HighPart && t.1 == target.1)
                {
                    targets.push(target);
                }
            }
            return targets;
        }
        targets
    }

    /// `Some(in HDR)` for an HDR-capable target; `None` when it cannot show HDR or cannot be read.
    fn read_target(adapter: LUID, id: u32) -> Option<bool> {
        let mut info = AdvancedColorInfo2 {
            header: header::<AdvancedColorInfo2>(GET_ADVANCED_COLOR_INFO_2, adapter, id),
            value: 0,
            color_encoding: 0,
            bits_per_color_channel: 0,
            active_color_mode: 0,
        };
        // SAFETY: the packet starts with its header and its size says how large it is.
        if unsafe { DisplayConfigGetDeviceInfo(&mut info.header) } != 0 || info.value & HDR_SUPPORTED == 0 {
            return None;
        }
        Some(info.active_color_mode == COLOR_MODE_HDR || info.value & HDR_USER_ENABLED != 0)
    }

    pub fn read() -> State {
        let mut state = State::default();
        for (adapter, id) in targets() {
            if let Some(on) = read_target(adapter, id) {
                state.capable += 1;
                state.on += usize::from(on);
            }
        }
        state
    }

    /// Turns HDR on or off on every HDR-capable display; returns how many changed.
    pub fn set(enabled: bool) -> usize {
        let mut changed = 0;
        for (adapter, id) in targets() {
            if read_target(adapter, id).is_some_and(|on| on != enabled) {
                let packet = SetHdrState {
                    header: header::<SetHdrState>(SET_HDR_STATE, adapter, id),
                    value: u32::from(enabled),
                };
                // SAFETY: as above.
                if unsafe { DisplayConfigSetDeviceInfo(&packet.header) } == 0 {
                    changed += 1;
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_the_displays() {
        assert_eq!(State { capable: 0, on: 0 }.describe(), "Not supported");
        assert_eq!(State { capable: 1, on: 0 }.describe(), "Off");
        assert_eq!(State { capable: 2, on: 2 }.describe(), "On");
        assert_eq!(State { capable: 2, on: 1 }.describe(), "On for some displays");
        assert!(!State { capable: 2, on: 1 }.all_on());
        assert!(State { capable: 1, on: 1 }.all_on());
    }

    /// Read-only: reading must not fail or change anything, whatever the displays.
    #[cfg(windows)]
    #[test]
    fn reads_the_displays() {
        let state = read();
        assert!(state.on <= state.capable);
    }
}
