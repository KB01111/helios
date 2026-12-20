//! Optional background Precision Touchpad listener. Raw input observes a gesture
//! without suppressing the Windows action, so this is explicitly opt-in.
use futures::channel::mpsc::UnboundedSender;
use std::time::{Duration, Instant};
use windows::Win32::{
    Devices::HumanInterfaceDevice::*,
    Foundation::HANDLE,
    UI::{Input::*, WindowsAndMessaging::*},
};
use windows::core::w;

#[derive(Default)]
struct Swipe {
    origin: Option<(Instant, u32, f32, f32)>,
    fired: bool,
    drag: Option<(Instant, f32, f32)>,
}

impl Swipe {
    fn horizontal(&mut self, now: Instant, id: u32, x: f32, y: f32) -> Option<(f32, Option<f32>)> {
        let (_, finger, left, top) = self.origin?;
        let dx = x - left;
        if self.fired || id != finger || (self.drag.is_none() && (dx.abs() < 0.025 || dx.abs() < 1.5 * (y - top).abs()))
        {
            return None;
        }
        let velocity = self.drag.map_or(0., |(t, last, v)| {
            let dt = now.duration_since(t).as_secs_f32().max(0.001);
            0.6 * v + 0.4 * ((dx - last) / dt).clamp(-5., 5.)
        });
        self.drag = Some((now, dx, velocity));
        Some((dx, None))
    }
    fn release(&mut self, now: Instant) -> Option<(f32, Option<f32>)> {
        let (t, x, v) = self.drag.take()?;
        *self = Self::default();
        Some((x, Some(if now.duration_since(t) > Duration::from_millis(75) { 0. } else { v })))
    }
    fn sample(&mut self, now: Instant, count: u32, id: u32, x: f32, y: f32) -> bool {
        if count != 3 {
            *self = Self::default();
            return false;
        }
        let (start, finger, left, top) = *self.origin.get_or_insert((now, id, x, y));
        if self.fired || self.drag.is_some() {
            return false;
        }
        if now.duration_since(start) > Duration::from_millis(650) {
            self.origin = Some((now, id, x, y));
            return false;
        }
        if id != finger {
            return false;
        }
        let up = top - y;
        self.fired = up >= 0.16 && up > 1.5 * (x - left).abs();
        self.fired
    }
}

struct Pad {
    device: HANDLE,
    descriptor: Vec<usize>,
    link: u16,
    extent: [f32; 2],
    swipe: Swipe,
}

impl Pad {
    fn open(device: HANDLE) -> Option<Self> {
        // SAFETY: the OS supplies the needed byte count. Both the aligned backing
        // buffer and the capabilities array live through every HID parser call.
        unsafe {
            let mut bytes = 0;
            if GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, None, &mut bytes) != 0
                || !(1..=1048576).contains(&bytes)
            {
                return None;
            }
            let mut descriptor = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
            let ptr = descriptor.as_mut_ptr();
            if GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, Some(ptr.cast()), &mut bytes) == u32::MAX {
                return None;
            }
            let data = PHIDP_PREPARSED_DATA(ptr as isize);
            let mut caps = HIDP_CAPS::default();
            HidP_GetCaps(data, &mut caps).ok().ok()?;
            let mut n = caps.NumberInputValueCaps;
            if n == 0 {
                return None;
            }
            let mut values = vec![HIDP_VALUE_CAPS::default(); n as usize];
            HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut n, data).ok().ok()?;
            values.truncate(n as usize);
            // Follow one stable contact in the first finger collection. The
            // contact count comes from the top-level digitizer collection.
            let link = values.iter().find(|v| v.LinkUsagePage == 13 && v.LinkUsage == 0x22)?.LinkCollection;
            let extent = |usage| {
                let v = values.iter().find(|v| {
                    v.LinkCollection == link
                        && v.UsagePage == 1
                        && if v.IsRange {
                            (v.Anonymous.Range.UsageMin..=v.Anonymous.Range.UsageMax).contains(&usage)
                        } else {
                            v.Anonymous.NotRange.Usage == usage
                        }
                })?;
                (v.LogicalMax > v.LogicalMin).then_some(v.LogicalMax as f32 - v.LogicalMin as f32)
            };
            Some(Self { device, descriptor, link, extent: [extent(0x30)?, extent(0x31)?], swipe: Swipe::default() })
        }
    }

    fn report(&mut self, report: &[u8], drag: &UnboundedSender<(f32, Option<f32>)>) -> Option<bool> {
        let read = |page, link, usage| {
            let mut value = 0;
            // SAFETY: descriptor belongs to this device and report is a complete HID record.
            unsafe {
                HidP_GetUsageValue(
                    HidP_Input,
                    page,
                    Some(link),
                    usage,
                    &mut value,
                    PHIDP_PREPARSED_DATA(self.descriptor.as_ptr() as isize),
                    report,
                )
                .ok()
                .ok()?;
            }
            Some(value)
        };
        let count = read(13, 0, 0x54)?;
        // Hybrid devices send the remaining contacts with count zero.
        // Only the first report of a frame carries the full count.
        if count == 0 {
            return None;
        }
        if count != 3 {
            if let Some(end) = self.swipe.release(Instant::now()) {
                let _ = drag.unbounded_send(end);
            }
            self.swipe = Swipe::default();
            return Some(false);
        }
        // Contact count includes lifting fingers. Check Tip Switch on the tracked collection.
        let mut buttons = [USAGE_AND_PAGE::default(); 32];
        let mut len = buttons.len() as u32;
        // SAFETY: len is the capacity of buttons, and the descriptor belongs to this report.
        unsafe {
            HidP_GetUsagesEx(
                HidP_Input,
                Some(self.link),
                buttons.as_mut_ptr(),
                &mut len,
                PHIDP_PREPARSED_DATA(self.descriptor.as_ptr() as isize),
                report,
            )
            .ok()
            .ok()?;
        }
        if !buttons[..len as usize].iter().any(|b| b.UsagePage == 13 && b.Usage == 0x42) {
            if let Some(end) = self.swipe.release(Instant::now()) {
                let _ = drag.unbounded_send(end);
            }
            self.swipe = Swipe::default();
            return Some(false);
        }
        let id = read(13, self.link, 0x51)?;
        let x = read(1, self.link, 0x30)? as f32 / self.extent[0];
        let y = read(1, self.link, 0x31)? as f32 / self.extent[1];
        let now = Instant::now();
        if let Some(delta) = self.swipe.horizontal(now, id, x, y) {
            let _ = drag.unbounded_send(delta);
        }
        Some(self.swipe.sample(now, count, id, x, y))
    }
}

pub(super) fn start(tx: UnboundedSender<isize>, drag: UnboundedSender<(f32, Option<f32>)>) {
    if let Err(e) = std::thread::Builder::new().name("overview-touchpad".into()).spawn(move || {
        if let Err(e) = listen(tx, drag) {
            eprintln!("Overview touchpad unavailable: {e}");
        }
    }) {
        eprintln!("Overview touchpad thread: {e}");
    }
}

fn listen(tx: UnboundedSender<isize>, drag: UnboundedSender<(f32, Option<f32>)>) -> windows::core::Result<()> {
    // SAFETY: thread-local message-only window. Block in GetMessage when idle.
    unsafe {
        let hwnd = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?;
        let device = RAWINPUTDEVICE {
            usUsagePage: 13,
            usUsage: 5,
            dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
            hwndTarget: hwnd,
        };
        RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32)?;
        let mut msg = MSG::default();
        let mut pad: Option<Pad> = None;
        let mut packet = [0usize; 1024];
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_INPUT_DEVICE_CHANGE {
                pad = None;
            }
            if msg.message == WM_INPUT {
                let mut bytes = size_of_val(&packet) as u32;
                let len = GetRawInputData(
                    HRAWINPUT(msg.lParam.0 as _),
                    RID_INPUT,
                    Some(packet.as_mut_ptr().cast()),
                    &mut bytes,
                    size_of::<RAWINPUTHEADER>() as u32,
                ) as usize;
                let offset = std::mem::offset_of!(RAWINPUT, data) + std::mem::offset_of!(RAWHID, bRawData);
                if (offset..=size_of_val(&packet)).contains(&len) {
                    let raw = &*packet.as_ptr().cast::<RAWINPUT>();
                    if raw.header.dwType == RIM_TYPEHID.0 {
                        let hid = raw.data.hid;
                        let device = raw.header.hDevice;
                        if pad.as_ref().is_none_or(|p| p.device != device) {
                            pad = Pad::open(device);
                        }
                        let size = hid.dwSizeHid as usize;
                        if let Some(p) = &mut pad
                            && size > 0
                        {
                            let data =
                                std::slice::from_raw_parts(packet.as_ptr().cast::<u8>().add(offset), len - offset);
                            for report in data.chunks_exact(size).take(hid.dwCount as usize) {
                                if p.report(report, &drag) == Some(true)
                                    && tx.unbounded_send(GetForegroundWindow().0 as isize).is_err()
                                {
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
            }
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

#[test]
fn horizontal_release_is_latched_and_preserves_direction() {
    let mut s = Swipe::default();
    let t = Instant::now();
    s.sample(t, 3, 7, 0.6, 0.5);
    assert_eq!(s.horizontal(t, 7, 0.5, 0.5).unwrap().1, None);
    s.horizontal(t + Duration::from_millis(20), 7, 0.4, 0.5);
    assert!(s.release(t + Duration::from_millis(22)).unwrap().1.unwrap() < 0.);
    assert!(s.release(t).is_none());
}
#[test]
fn three_finger_up_is_directional_timed_and_latched() {
    let mut s = Swipe::default();
    let t = Instant::now();
    for count in [2, 4, 3] {
        assert!(!s.sample(t, count, 1, 0.5, 0.8));
    }
    assert!(!s.sample(t, 3, 1, 0.9, 0.6));
    assert!(!s.sample(t, 3, 2, 0.5, 0.5));
    assert!(s.sample(t, 3, 1, 0.5, 0.5));
    assert!(!s.sample(t, 3, 1, 0.5, 0.3));
    assert!(!s.sample(t, 2, 1, 0.5, 0.8));
    assert!(!s.sample(t, 3, 1, 0.5, 0.8));
    assert!(!s.sample(t + Duration::from_secs(1), 3, 1, 0.5, 0.4));
    assert!(s.sample(t + Duration::from_millis(1100), 3, 1, 0.5, 0.2));
    assert!(!s.sample(t + Duration::from_secs(2), 3, 1, 0.5, 0.0));
}
