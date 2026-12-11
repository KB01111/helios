//! Windows 11's power mode (Settings > System > Power > Power mode): an overlay on the active power plan. powrprof
//! exports the overlay functions Settings itself uses; they are not in the SDK headers, so they are looked up at run
//! time and the Control Center hides the tile when they are missing. Mirrors the hub's `SessionControls`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Efficiency,
    Balanced,
    Performance,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Efficiency => "Efficiency",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
        }
    }

    /// The tile cycles Balanced → Performance → Efficiency → Balanced (Settings calls them best performance and best
    /// power efficiency).
    pub fn next(self) -> Self {
        match self {
            Self::Balanced => Self::Performance,
            Self::Performance => Self::Efficiency,
            Self::Efficiency => Self::Balanced,
        }
    }

    fn overlay(self) -> u128 {
        match self {
            Self::Efficiency => EFFICIENCY,
            Self::Balanced => 0,
            Self::Performance => PERFORMANCE,
        }
    }

    fn from_overlay(overlay: u128) -> Self {
        match overlay {
            EFFICIENCY => Self::Efficiency,
            PERFORMANCE => Self::Performance,
            _ => Self::Balanced,
        }
    }
}

const EFFICIENCY: u128 = 0x961cc777_2547_4f9d_8174_7d86181b8a7a;
const PERFORMANCE: u128 = 0xded574b5_45a0_4f42_8737_46345c09c238;

#[cfg(windows)]
pub use imp::{read, set};

#[cfg(not(windows))]
pub fn read() -> Option<Mode> {
    None
}

#[cfg(not(windows))]
pub fn set(_mode: Mode) -> bool {
    false
}

#[cfg(windows)]
mod imp {
    use super::Mode;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::{GUID, PCSTR, w};

    type Get = unsafe extern "system" fn(*mut GUID) -> u32;
    type Set = unsafe extern "system" fn(GUID) -> u32;

    fn export(name: PCSTR) -> Option<unsafe extern "system" fn() -> isize> {
        // SAFETY: loads a system DLL by name; it stays loaded for the life of the process.
        let module = unsafe { LoadLibraryExW(w!("powrprof.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
        // SAFETY: a valid module and a NUL-terminated name.
        unsafe { GetProcAddress(module, name) }
    }

    /// The current mode, or `None` when this Windows has no power modes.
    pub fn read() -> Option<Mode> {
        let get = export(windows::core::s!("PowerGetEffectiveOverlayScheme"))?;
        // SAFETY: the export has this signature (it is what Settings calls).
        let get: Get = unsafe { std::mem::transmute(get) };
        let mut overlay = GUID::zeroed();
        // SAFETY: a valid out-pointer.
        if unsafe { get(&mut overlay) } != 0 {
            return None;
        }
        Some(Mode::from_overlay(overlay.to_u128()))
    }

    pub fn set(mode: Mode) -> bool {
        let Some(set) = export(windows::core::s!("PowerSetActiveOverlayScheme")) else { return false };
        // SAFETY: as above.
        let set: Set = unsafe { std::mem::transmute(set) };
        // SAFETY: takes the GUID by value.
        unsafe { set(GUID::from_u128(mode.overlay())) == 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_through_the_modes() {
        assert_eq!(Mode::Balanced.next(), Mode::Performance);
        assert_eq!(Mode::Performance.next(), Mode::Efficiency);
        assert_eq!(Mode::Efficiency.next(), Mode::Balanced);
        for mode in [Mode::Efficiency, Mode::Balanced, Mode::Performance] {
            assert_eq!(Mode::from_overlay(mode.overlay()), mode);
        }
    }

    /// Writes back the mode that is already set, so it exercises the call without changing anything.
    #[cfg(windows)]
    #[test]
    fn writes_back_the_current_mode() {
        if let Some(mode) = read() {
            assert!(set(mode), "setting the current mode {mode:?}");
            assert_eq!(read(), Some(mode));
        }
    }
}
