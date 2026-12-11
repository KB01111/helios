//! Per-app volume: the audio sessions on the default speaker (`IAudioSessionManager2`), the way Windows' volume
//! mixer lists them. An app with several sessions (a browser's tabs) or several processes (a packaged app's host and
//! its WebView) is one row; its slider and mute apply to all of them.

/// One app's sound on the default speaker.
#[derive(Debug, Clone, PartialEq)]
pub struct AppVolume {
    /// Its processes (usually one).
    pub pids: Vec<u32>,
    pub name: String,
    /// Where its icon comes from: `shell:AppsFolder\<AUMID>` for a packaged app, else the executable; empty for
    /// System sounds.
    pub icon: String,
    pub volume: f32,
    pub muted: bool,
    /// Playing right now (otherwise the session is open but quiet).
    pub active: bool,
    pub system: bool,
}

/// One row per app (sessions of one process, or of processes with the same packaged app or executable, merge:
/// active if any is, the loudest volume, muted only if all are), playing apps first, then by name, System sounds last.
pub fn merge(sessions: Vec<AppVolume>) -> Vec<AppVolume> {
    let mut apps: Vec<AppVolume> = Vec::new();
    for session in sessions {
        let same = |app: &AppVolume| {
            app.system == session.system
                && (app.pids.iter().any(|pid| session.pids.contains(pid))
                    || !app.icon.is_empty() && app.icon == session.icon)
        };
        match apps.iter_mut().find(|app| same(app)) {
            Some(app) => {
                for pid in &session.pids {
                    if !app.pids.contains(pid) {
                        app.pids.push(*pid);
                    }
                }
                app.active |= session.active;
                app.volume = app.volume.max(session.volume);
                app.muted &= session.muted;
                if app.name.is_empty() {
                    app.name = session.name;
                }
            }
            None => apps.push(session),
        }
    }
    apps.sort_by(|a, b| {
        a.system
            .cmp(&b.system)
            .then(b.active.cmp(&a.active))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    apps
}

/// A session's own display name when it is real text (not an `@dll,-id` resource reference).
pub fn usable_name(name: &str) -> Option<&str> {
    let name = name.trim();
    (!name.is_empty() && !name.starts_with('@')).then_some(name)
}

/// The executable's file name without `.exe`, as a last resort.
pub fn exe_stem(exe: &str) -> String {
    let file = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(file).to_string()
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Media::Audio::{
        AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eConsole, eRender,
    };
    use windows::Win32::Storage::EnhancedStorage::PKEY_FileDescription;
    use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Shell::{IShellItem, IShellItem2, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
    use windows::core::{GUID, HSTRING, Interface, PWSTR};

    use super::{AppVolume, exe_stem, merge, usable_name};

    /// Tags Helios's own writes (the same context as the speaker volume, so nothing echoes them back).
    const CONTEXT: GUID = GUID::from_u128(crate::quick::HELIOS_AUDIO_CONTEXT);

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

    /// Every live session on the default speaker, with its control and volume interfaces.
    fn sessions() -> Vec<(IAudioSessionControl2, ISimpleAudioVolume)> {
        // SAFETY: COM calls on owned interfaces inside the MTA.
        unsafe {
            let Ok(devices) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
                return Vec::new();
            };
            let Ok(manager) = devices
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .and_then(|device| device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
            else {
                return Vec::new();
            };
            let Ok(list) = manager.GetSessionEnumerator() else { return Vec::new() };
            let count = list.GetCount().unwrap_or(0);
            (0..count)
                .filter_map(|index| {
                    let control = list.GetSession(index).ok()?;
                    if control.GetState().ok()? == AudioSessionStateExpired {
                        return None;
                    }
                    Some((control.cast::<IAudioSessionControl2>().ok()?, control.cast::<ISimpleAudioVolume>().ok()?))
                })
                .collect()
        }
    }

    fn image_path(pid: u32) -> Option<String> {
        // SAFETY: the handle is closed before returning; the buffer outlives the call.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buffer = [0u16; 1024];
            let mut length = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length);
            let _ = CloseHandle(process);
            ok.ok().map(|()| String::from_utf16_lossy(&buffer[..length as usize]))
        }
    }

    /// A packaged app's AppUserModelID (`None` for a plain Win32 process).
    fn package_app(pid: u32) -> Option<String> {
        // SAFETY: the handle is closed before returning; the buffer outlives the call.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buffer = [0u16; 512];
            let mut length = buffer.len() as u32;
            let status = GetApplicationUserModelId(process, &mut length, Some(PWSTR(buffer.as_mut_ptr())));
            let _ = CloseHandle(process);
            let id = String::from_utf16_lossy(&buffer[..(length as usize).saturating_sub(1)]);
            (status.is_ok() && !id.is_empty()).then_some(id)
        }
    }

    /// The name the shell shows for an item (a packaged app's name, as in Start).
    fn shell_name(parsing_name: &str) -> Option<String> {
        // SAFETY: COM calls with owned interfaces; the returned string is freed after copying.
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(parsing_name), None).ok()?;
            let text = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
            let value = text.to_string().ok();
            CoTaskMemFree(Some(text.0 as *const _));
            value.filter(|v| !v.trim().is_empty())
        }
    }

    /// The executable's description ("Google Chrome" for chrome.exe).
    fn description(exe: &str) -> Option<String> {
        // SAFETY: COM calls with owned interfaces; the returned string is freed by PWSTR's owner below.
        unsafe {
            let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(exe), None).ok()?;
            let text = item.GetString(&PKEY_FileDescription).ok()?;
            let value = text.to_string().ok();
            CoTaskMemFree(Some(text.0 as *const _));
            value.filter(|v| !v.trim().is_empty())
        }
    }

    fn read(control: &IAudioSessionControl2, volume: &ISimpleAudioVolume) -> Option<AppVolume> {
        // SAFETY: getters on live interfaces; the display name is freed after copying.
        unsafe {
            let pid = control.GetProcessId().unwrap_or(0);
            let system = control.IsSystemSoundsSession().0 == 0;
            let own = control.GetDisplayName().ok().map(|text| {
                let value = text.to_string().unwrap_or_default();
                CoTaskMemFree(Some(text.0 as *const _));
                value
            });
            let exe = if system { String::new() } else { image_path(pid).unwrap_or_default() };
            let packaged = if system { None } else { package_app(pid).map(|id| format!("shell:AppsFolder\\{id}")) };
            let name = if system {
                "System sounds".to_string()
            } else if let Some(name) = own.as_deref().and_then(usable_name) {
                name.to_string()
            } else if let Some(name) = packaged.as_deref().and_then(shell_name) {
                name
            } else if let Some(name) = description(&exe) {
                name
            } else if !exe.is_empty() {
                exe_stem(&exe)
            } else {
                return None;
            };
            Some(AppVolume {
                pids: vec![pid],
                name,
                icon: packaged.unwrap_or(exe),
                volume: volume.GetMasterVolume().ok()?,
                muted: volume.GetMute().ok()?.as_bool(),
                active: control.GetState().ok()? == AudioSessionStateActive,
                system,
            })
        }
    }

    /// The apps with sound on the default speaker, one row each.
    pub fn apps() -> Vec<AppVolume> {
        with_mta(|| {
            let own = std::process::id();
            merge(
                sessions()
                    .iter()
                    .filter_map(|(control, volume)| read(control, volume))
                    .filter(|app| !app.pids.contains(&own))
                    .collect(),
            )
        })
    }

    fn each_of(pids: &[u32], system: bool, mut work: impl FnMut(&ISimpleAudioVolume)) {
        with_mta(|| {
            for (control, volume) in sessions() {
                // SAFETY: getters on a live interface.
                let (session_pid, session_system) =
                    unsafe { (control.GetProcessId().unwrap_or(0), control.IsSystemSoundsSession().0 == 0) };
                if pids.contains(&session_pid) && session_system == system {
                    work(&volume);
                }
            }
        })
    }

    /// Sets the app's volume (0–1) on every one of its sessions; a volume above zero unmutes it.
    pub fn set_volume(pids: &[u32], system: bool, level: f32) {
        each_of(pids, system, |volume| {
            // SAFETY: setters on a live interface; CONTEXT outlives the call.
            unsafe {
                let _ = volume.SetMasterVolume(level.clamp(0., 1.), &CONTEXT);
                if level > 0. {
                    let _ = volume.SetMute(false, &CONTEXT);
                }
            }
        });
    }

    pub fn set_muted(pids: &[u32], system: bool, muted: bool) {
        each_of(pids, system, |volume| {
            // SAFETY: as above.
            unsafe {
                let _ = volume.SetMute(muted, &CONTEXT);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(pid: u32, name: &str, volume: f32, muted: bool, active: bool) -> AppVolume {
        AppVolume { pids: vec![pid], name: name.into(), icon: String::new(), volume, muted, active, system: false }
    }

    #[test]
    fn sessions_of_one_app_merge_and_playing_apps_come_first() {
        let mut system = app(0, "System sounds", 1., false, true);
        system.system = true;
        let merged = merge(vec![
            system,
            app(7, "Zoom", 0.5, true, false),
            app(3, "Chrome", 0.4, true, false),
            app(3, "Chrome", 0.8, false, true),
            app(9, "audacity", 1., false, false),
        ]);
        let names: Vec<&str> = merged.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Chrome", "audacity", "Zoom", "System sounds"]);
        assert_eq!(merged[0].pids, [3]);
        assert_eq!(merged[0].volume, 0.8);
        assert!(!merged[0].muted, "muted only when every session is");
        assert!(merged[0].active);
    }

    #[test]
    fn processes_of_one_packaged_app_merge() {
        let mut host = app(1, "WhatsApp", 0.5, false, false);
        host.icon = r"shell:AppsFolder\WhatsApp!App".into();
        let mut view = app(2, "WhatsApp", 0.7, false, true);
        view.icon = host.icon.clone();
        let other = app(3, "Notepad", 1., false, false);
        let merged = merge(vec![host, view, other]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].pids, [1, 2]);
        assert!(merged[0].active);
    }

    #[test]
    fn names_fall_back_sensibly() {
        assert_eq!(usable_name("@%SystemRoot%\\System32\\AudioSrv.Dll,-202"), None);
        assert_eq!(usable_name("  "), None);
        assert_eq!(usable_name("Spotify"), Some("Spotify"));
        assert_eq!(exe_stem("C:\\Program Files\\Spotify\\Spotify.exe"), "Spotify");
        assert_eq!(exe_stem("C:/x/APP.EXE"), "APP");
    }

    #[cfg(windows)]
    #[test]
    fn reads_the_apps_on_this_pc() {
        // Read-only.
        for app in apps() {
            eprintln!(
                "{} (pids {:?}): {:.0}%{}",
                app.name,
                app.pids,
                app.volume * 100.,
                if app.muted { " muted" } else { "" }
            );
            assert!((0. ..=1.).contains(&app.volume));
        }
        // The write path, without changing anything audible: System sounds' own volume written back.
        // Only when unmuted: a write above zero unmutes.
        if let Some(system) = apps().into_iter().find(|app| app.system && !app.muted) {
            set_volume(&system.pids, true, system.volume);
            let after = apps().into_iter().find(|app| app.system).expect("System sounds is still there");
            assert!((after.volume - system.volume).abs() < 0.01);
            assert_eq!(after.muted, system.muted, "writing the same volume leaves mute alone");
        }
    }
}
