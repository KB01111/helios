//! Now playing: whatever reports to Windows' media controls (Spotify, browsers, Media Player, …), read through the
//! Global System Media Transport Controls (GSMTC) session manager.
//!
//! One worker thread owns every WinRT object. It sleeps on a channel and wakes only when Windows raises an event
//! (the current session, its track, its playback state or its timeline changed) or when the desktop sends a
//! command. Cover art is decoded there, once per track, scaled down and tinted, so painting never decodes.
//! The pure rules at the top (timeline maths, names, the art tint) are what the tests cover.

use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::RenderImage;
use image::{ImageReader, Limits};
use smallvec::smallvec;

/// Maximum dimensions and decoded RGBA buffer accepted for cover art before rejecting an image.
pub const MAX_ART_EDGE: u32 = 2048;
pub const MAX_ART_ALLOC: u64 = 16 * 1024 * 1024;

/// One snapshot of the current media session.
#[derive(Debug, Clone, PartialEq)]
pub struct NowPlaying {
    /// The player's AppUserModelID (`Spotify.exe`, `MSEdge`, `Microsoft.ZuneMusic_…!Microsoft.ZuneMusic`).
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_previous: bool,
    pub can_next: bool,
    pub can_seek: bool,
    pub can_toggle: bool,
    pub timeline: Option<Timeline>,
    pub art: Option<Artwork>,
}

/// Where playback was at `sampled`, so the position can be extrapolated without asking Windows every second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timeline {
    pub position: Duration,
    pub duration: Duration,
    pub sampled: Instant,
}

impl Timeline {
    /// The position now: it advances while playing and never runs past the end.
    pub fn position_at(&self, now: Instant, playing: bool) -> Duration {
        let advanced =
            if playing { self.position + now.saturating_duration_since(self.sampled) } else { self.position };
        advanced.min(self.duration)
    }

    /// Played fraction, 0–1.
    pub fn progress_at(&self, now: Instant, playing: bool) -> f32 {
        if self.duration.is_zero() {
            return 0.;
        }
        (self.position_at(now, playing).as_secs_f32() / self.duration.as_secs_f32()).clamp(0., 1.)
    }
}

/// Cover art, decoded and ready to paint, and the color the widget washes its glass with.
#[derive(Debug, Clone)]
pub struct Artwork {
    pub image: Arc<RenderImage>,
    /// A readable tint taken from the art (sRGB).
    pub tint: [u8; 3],
    key: u64,
}

impl PartialEq for Artwork {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

/// `m:ss`, or `h:mm:ss` from an hour.
pub fn format_time(duration: Duration) -> String {
    let total = duration.as_secs();
    let (hours, minutes, seconds) = (total / 3600, (total / 60) % 60, total % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// A readable name for a player from its AppUserModelID, when the app list does not know it.
pub fn player_name(app_id: &str) -> String {
    let id = app_id.rsplit(['\\', '/']).next().unwrap_or(app_id);
    let id = id.rsplit('!').next().unwrap_or(id);
    let stem = id.strip_suffix(".exe").or_else(|| id.strip_suffix(".EXE")).unwrap_or(id);
    let known = [
        ("spotify", "Spotify"),
        ("msedge", "Microsoft Edge"),
        ("chrome", "Chrome"),
        ("firefox", "Firefox"),
        ("brave", "Brave"),
        ("vlc", "VLC"),
        ("zunemusic", "Media Player"),
        ("zunevideo", "Movies & TV"),
        ("applemusic", "Apple Music"),
        ("tidal", "TIDAL"),
        ("discord", "Discord"),
    ];
    let lower = stem.to_lowercase();
    if let Some((_, name)) = known.iter().find(|(key, _)| lower.ends_with(key)) {
        return (*name).to_string();
    }
    // `Publisher.App` → `App`.
    stem.rsplit('.').next().unwrap_or(stem).to_string()
}

/// A tint from RGBA pixels: the saturation-weighted average color, so a grey border does not drown out the art,
/// then held in a lightness band that stays readable under white text on dark glass.
pub fn art_tint(rgba: &[u8]) -> [u8; 3] {
    let (mut r, mut g, mut b, mut weight) = (0f32, 0f32, 0f32, 0f32);
    for pixel in rgba.as_chunks::<4>().0.iter().step_by(3) {
        let [pr, pg, pb, pa] = [pixel[0], pixel[1], pixel[2], pixel[3]].map(f32::from);
        let (max, min) = (pr.max(pg).max(pb), pr.min(pg).min(pb));
        let w = (pa / 255.) * (0.08 + (max - min) / 255.);
        r += pr * w;
        g += pg * w;
        b += pb * w;
        weight += w;
    }
    if weight <= f32::EPSILON {
        return [96, 120, 160];
    }
    let color = [r / weight, g / weight, b / weight];
    let max = color.iter().copied().fold(0f32, f32::max);
    // Lift dark art and tame bright art: the brightest channel ends up between 120 and 210.
    let scale = if max < 1. { 1. } else { max.clamp(120., 210.) / max };
    color.map(|c| (c * scale).round().clamp(0., 255.) as u8)
}

/// Whether an existing track's artwork can be reused without re-reading the thumbnail stream.
/// When `reread_art` is true (session or media-properties change), the thumbnail is always checked again
/// even if the app ID, title and artist are unchanged.
pub fn should_reuse_art(same_track: bool, reread_art: bool) -> bool {
    same_track && !reread_art
}

/// Bounded exponential backoff for transient WinRT bind or properties-read failures.
#[derive(Debug, Default)]
pub struct RetryBackoff {
    attempts: u32,
}

impl RetryBackoff {
    const MAX_ATTEMPTS: u32 = 5;
    const BASE_MS: u64 = 250;

    pub fn next_delay(&mut self) -> Option<Duration> {
        if self.attempts >= Self::MAX_ATTEMPTS {
            return None;
        }
        let delay = Duration::from_millis(Self::BASE_MS << self.attempts);
        self.attempts += 1;
        Some(delay)
    }

    pub fn reset(&mut self) {
        self.attempts = 0;
    }
}

/// Decodes cover art from raw image bytes with explicit dimension and allocation limits before full decoding.
/// If `existing` already matches the raw byte hash, returns it without re-decoding.
pub fn decode_artwork_bytes(bytes: &[u8], existing: Option<&Artwork>) -> Option<Artwork> {
    if bytes.is_empty() {
        return None;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    let key = hasher.finish();
    if let Some(existing) = existing
        && existing.key == key
    {
        return Some(existing.clone());
    }

    let (width, height) = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    let decoded_bytes = u64::from(width).checked_mul(u64::from(height))?.checked_mul(4)?;
    if width == 0 || height == 0 || width > MAX_ART_EDGE || height > MAX_ART_EDGE || decoded_bytes > MAX_ART_ALLOC {
        return None;
    }

    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_ART_EDGE);
    limits.max_image_height = Some(MAX_ART_EDGE);
    limits.max_alloc = Some(MAX_ART_ALLOC);
    reader.limits(limits);

    let mut rgba = reader.decode().ok()?.thumbnail(192, 192).to_rgba8();
    let tint = art_tint(rgba.as_raw());
    // GPUI paints BGRA.
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Artwork { image: Arc::new(RenderImage::new(smallvec![image::Frame::new(rgba)])), tint, key })
}

/// What the desktop can ask the player to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    TogglePlay,
    Next,
    Previous,
    SeekBy(i32),
}

fn advance_position(position: i64, elapsed: i64, rate: Option<f64>) -> i64 {
    let rate = rate.filter(|r| r.is_finite()).unwrap_or(1.0);
    position.saturating_add((elapsed as f64 * rate).round() as i64)
}

#[test]
fn seek_uses_session_rate() {
    assert_eq!(advance_position(30, 15, Some(2.0)), 60);
    assert_eq!(advance_position(30, 10, Some(0.5)), 35);
    assert_eq!(advance_position(30, 0, Some(2.0)), 30);
    assert_eq!(advance_position(30, 10, None), 40);
    assert_eq!(advance_position(30, 10, Some(f64::NAN)), 40);
}

fn seek_target(position: i64, start: i64, end: i64, seconds: i32) -> Option<i64> {
    (start < end).then(|| position.clamp(start, end).saturating_add(i64::from(seconds) * 10_000_000).clamp(start, end))
}

#[test]
fn seek_respects_nonzero_bounds_and_invalid_timelines() {
    assert_eq!(seek_target(i64::MAX, 0, 300_000_000, -10), Some(200_000_000));
    assert_eq!(seek_target(100, 50, 200, -10), Some(50));
    assert_eq!(seek_target(i64::MAX - 1, 0, i64::MAX, 10), Some(i64::MAX));
    assert_eq!(seek_target(100, 0, 0, 10), None);
    assert_eq!(seek_target(0, 0, 200_000_000, 10), Some(100_000_000));
}

#[cfg(windows)]
pub use imp::{MediaHandle, start};

#[cfg(windows)]
mod imp {
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use futures::channel::mpsc::UnboundedSender;
    use windows::Foundation::TypedEventHandler;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    use super::{Artwork, MediaCommand, NowPlaying, RetryBackoff, Timeline, decode_artwork_bytes, should_reuse_art};

    const COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
    const MAX_IN_FLIGHT_COMMANDS: usize = 8;

    enum Wake {
        /// The current session changed: rebind the per-session handlers.
        Session,
        /// The track changed: read the art again.
        Track,
        /// Playback state or timeline changed.
        Playback,
        Command(MediaCommand),
    }

    /// Sends commands to the media thread. Dropping it lets the thread exit.
    #[derive(Clone)]
    pub struct MediaHandle {
        wake: Sender<Wake>,
    }

    impl MediaHandle {
        pub fn send(&self, command: MediaCommand) -> bool {
            self.wake.send(Wake::Command(command)).is_ok()
        }
    }

    /// Starts the media thread. Every change arrives on `updates` as the full snapshot (`None`: nothing playing).
    pub fn start(updates: UnboundedSender<Option<NowPlaying>>) -> Option<MediaHandle> {
        let (wake, wakes) = channel::<Wake>();
        let events = wake.clone();
        std::thread::Builder::new()
            .name("helios-shell-media".into())
            .spawn(move || {
                // SAFETY: balanced with CoUninitialize when initialization succeeded.
                let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                if let Err(error) = run(&events, &wakes, &updates) {
                    eprintln!("helios-gpui-shell: media sessions unavailable ({error})");
                }
                if initialized {
                    // SAFETY: matches the successful CoInitializeEx above.
                    unsafe { CoUninitialize() };
                }
            })
            .ok()?;
        Some(MediaHandle { wake })
    }

    struct Bound {
        session: Session,
        tokens: [i64; 3],
    }

    impl Bound {
        fn unbind(self) {
            let [media, playback, timeline] = self.tokens;
            let _ = self.session.RemoveMediaPropertiesChanged(media);
            let _ = self.session.RemovePlaybackInfoChanged(playback);
            let _ = self.session.RemoveTimelinePropertiesChanged(timeline);
        }
    }

    struct InFlightCommand {
        deadline: Instant,
        is_started: Box<dyn Fn() -> bool>,
        cancel: Box<dyn FnOnce()>,
    }

    fn prune_in_flight(in_flight: &mut Vec<InFlightCommand>, now: Instant) {
        let mut remaining = Vec::with_capacity(in_flight.len());
        for command in in_flight.drain(..) {
            if !(command.is_started)() {
                continue;
            }
            if now >= command.deadline {
                eprintln!("helios-gpui-shell: media command timed out; cancelling stalled operation");
                (command.cancel)();
            } else {
                remaining.push(command);
            }
        }
        *in_flight = remaining;
    }

    fn handler<A: windows::core::RuntimeType + 'static>(
        events: &Sender<Wake>,
        wake: fn() -> Wake,
    ) -> TypedEventHandler<Session, A> {
        let events = events.clone();
        TypedEventHandler::new(move |_, _| {
            let _ = events.send(wake());
            Ok(())
        })
    }

    fn bind(session: Session, events: &Sender<Wake>) -> windows::core::Result<Bound> {
        let media = session.MediaPropertiesChanged(&handler(events, || Wake::Track))?;
        let playback = match session.PlaybackInfoChanged(&handler(events, || Wake::Playback)) {
            Ok(token) => token,
            Err(error) => {
                let _ = session.RemoveMediaPropertiesChanged(media);
                return Err(error);
            }
        };
        let timeline = match session.TimelinePropertiesChanged(&handler(events, || Wake::Playback)) {
            Ok(token) => token,
            Err(error) => {
                let _ = session.RemoveMediaPropertiesChanged(media);
                let _ = session.RemovePlaybackInfoChanged(playback);
                return Err(error);
            }
        };
        Ok(Bound { session, tokens: [media, playback, timeline] })
    }

    enum BindOutcome {
        Bound(Bound),
        NoSession,
        Failed(windows::core::Error),
    }

    fn bind_current(manager: &Manager, events: &Sender<Wake>) -> BindOutcome {
        match manager.GetCurrentSession() {
            Ok(session) => match bind(session, events) {
                Ok(bound) => BindOutcome::Bound(bound),
                Err(error) => BindOutcome::Failed(error),
            },
            // WinRT returns S_OK with a null pointer when no session exists.
            Err(error) if error.code().is_ok() => BindOutcome::NoSession,
            Err(error) => BindOutcome::Failed(error),
        }
    }

    fn run(
        events: &Sender<Wake>,
        wakes: &Receiver<Wake>,
        updates: &UnboundedSender<Option<NowPlaying>>,
    ) -> windows::core::Result<()> {
        let manager = Manager::RequestAsync()?.join()?;
        let session_events = events.clone();
        let session_token = manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            let _ = session_events.send(Wake::Session);
            Ok(())
        }))?;

        let mut bound: Option<Bound> = None;
        let mut last: Option<NowPlaying> = None;
        let mut rebind = true;
        let mut reread_art = true;
        let mut bind_backoff = RetryBackoff::default();
        let mut read_backoff = RetryBackoff::default();
        let mut retry_rebind: Option<Instant> = None;
        let mut retry_read: Option<Instant> = None;
        let mut bind_needs_retry = false;
        let mut in_flight: Vec<InFlightCommand> = Vec::new();
        loop {
            let now = Instant::now();
            prune_in_flight(&mut in_flight, now);

            if rebind {
                if let Some(old) = bound.take() {
                    old.unbind();
                }
                retry_rebind = None;
                match bind_current(&manager, events) {
                    BindOutcome::Bound(session) => {
                        bound = Some(session);
                        bind_backoff.reset();
                        read_backoff.reset();
                        retry_read = None;
                        bind_needs_retry = false;
                    }
                    BindOutcome::NoSession => {
                        bound = None;
                        bind_backoff.reset();
                        read_backoff.reset();
                        retry_read = None;
                        bind_needs_retry = false;
                    }
                    BindOutcome::Failed(error) => {
                        eprintln!("helios-gpui-shell: media session bind failed ({error})");
                        bound = None;
                        bind_needs_retry = true;
                        retry_rebind = bind_backoff.next_delay().map(|delay| Instant::now() + delay);
                    }
                }
                reread_art = true;
            }

            if let Some(b) = &bound {
                match read(&b.session, last.as_ref(), reread_art) {
                    Ok(snapshot) => {
                        read_backoff.reset();
                        retry_read = None;
                        if snapshot != last {
                            if updates.unbounded_send(snapshot.clone()).is_err() {
                                break;
                            }
                            last = snapshot;
                        }
                    }
                    Err(error) => {
                        eprintln!("helios-gpui-shell: media properties read failed ({error})");
                        // Keep the last snapshot on transient failure and retry with bounded backoff.
                        if let Some(delay) = read_backoff.next_delay() {
                            retry_read = Some(Instant::now() + delay);
                        } else {
                            // Repeated failures may mean the session went stale; rebind once with bounded backoff.
                            retry_read = None;
                            retry_rebind = bind_backoff.next_delay().map(|delay| Instant::now() + delay);
                        }
                    }
                }
            } else if !bind_needs_retry && last.is_some() {
                if updates.unbounded_send(None).is_err() {
                    break;
                }
                last = None;
            }

            // Sleep until Windows or the desktop has something, or until the next retry/command deadline.
            let next_deadline =
                [retry_rebind, retry_read, in_flight.iter().map(|c| c.deadline).min()].into_iter().flatten().min();
            let first = match next_deadline {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    match wakes.recv_timeout(wait) {
                        Ok(wake) => Some(wake),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                None => match wakes.recv() {
                    Ok(wake) => Some(wake),
                    Err(_) => break,
                },
            };

            let now = Instant::now();
            (rebind, reread_art) = (false, false);
            if retry_rebind.is_some_and(|at| now >= at) {
                rebind = true;
                retry_rebind = None;
            }
            if retry_read.is_some_and(|at| now >= at) {
                retry_read = None;
            }

            if let Some(first) = first {
                // Players fire events in bursts, so coalesce a short burst once.
                let mut pending = vec![first];
                std::thread::sleep(Duration::from_millis(60));
                pending.extend(wakes.try_iter());
                for wake in pending {
                    match wake {
                        Wake::Session => {
                            rebind = true;
                            bind_backoff.reset();
                        }
                        Wake::Track => reread_art = true,
                        Wake::Playback => {}
                        Wake::Command(command) => {
                            if let Some(b) = &bound {
                                start_command(&b.session, command, &mut in_flight);
                            }
                        }
                    }
                }
                if bound.is_none() && bind_needs_retry {
                    rebind = true;
                }
            }
            if updates.is_closed() {
                break;
            }
        }
        for command in in_flight.drain(..) {
            if (command.is_started)() {
                (command.cancel)();
            }
        }
        if let Some(old) = bound.take() {
            old.unbind();
        }
        let _ = manager.RemoveCurrentSessionChanged(session_token);
        Ok(())
    }

    fn start_command(session: &Session, command: MediaCommand, in_flight: &mut Vec<InFlightCommand>) {
        let now = Instant::now();
        prune_in_flight(in_flight, now);
        if in_flight.len() >= MAX_IN_FLIGHT_COMMANDS {
            let oldest = in_flight.remove(0);
            if (oldest.is_started)() {
                (oldest.cancel)();
            }
        }
        let operation = match command {
            MediaCommand::TogglePlay => session.TryTogglePlayPauseAsync(),
            MediaCommand::Next => session.TrySkipNextAsync(),
            MediaCommand::Previous => session.TrySkipPreviousAsync(),
            MediaCommand::SeekBy(seconds) => {
                let Ok(timeline) = session.GetTimelineProperties() else { return };
                let (Ok(position), Ok(min), Ok(max)) =
                    (timeline.Position(), timeline.MinSeekTime(), timeline.MaxSeekTime())
                else {
                    return;
                };
                let info = session.GetPlaybackInfo().ok();
                let playing = info
                    .as_ref()
                    .and_then(|info| info.PlaybackStatus().ok())
                    .is_some_and(|status| status == Status::Playing);
                let elapsed = if playing {
                    timeline
                        .LastUpdatedTime()
                        .ok()
                        .filter(|updated| updated.UniversalTime > 0)
                        .map_or(0, |updated| now_ticks().saturating_sub(updated.UniversalTime).max(0))
                } else {
                    0
                };
                let rate = info.and_then(|info| info.PlaybackRate().ok()).and_then(|rate| rate.Value().ok());
                let position = super::advance_position(position.Duration, elapsed, rate);
                let Some(target) = super::seek_target(position, min.Duration, max.Duration, seconds) else {
                    return;
                };
                session.TryChangePlaybackPositionAsync(target)
            }
        };
        match operation {
            Ok(operation) => {
                // AsyncStatus::Started is 0; never block the event loop waiting for a stalled player.
                let status_check = operation.clone();
                in_flight.push(InFlightCommand {
                    deadline: now + COMMAND_TIMEOUT,
                    is_started: Box::new(move || status_check.Status().is_ok_and(|status| status.0 == 0)),
                    cancel: Box::new(move || {
                        let _ = operation.Cancel();
                    }),
                });
            }
            Err(error) => {
                eprintln!("helios-gpui-shell: media command {command:?} failed to start ({error})");
            }
        }
    }

    /// 100 ns ticks since 1601, now.
    fn now_ticks() -> i64 {
        const UNIX_TO_1601: i64 = 11_644_473_600 * 10_000_000;
        let since_unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        UNIX_TO_1601 + (since_unix.as_nanos() / 100) as i64
    }

    fn ticks(value: i64) -> Duration {
        Duration::from_nanos(value.max(0) as u64 * 100)
    }

    fn read(
        session: &Session,
        last: Option<&NowPlaying>,
        reread_art: bool,
    ) -> windows::core::Result<Option<NowPlaying>> {
        let properties = session.TryGetMediaPropertiesAsync()?.join()?;
        let title = properties.Title().map(|s| s.to_string()).unwrap_or_default();
        let artist = properties.Artist().map(|s| s.to_string()).unwrap_or_default();
        if title.is_empty() && artist.is_empty() {
            return Ok(None);
        }
        let app_id = session.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
        let info = session.GetPlaybackInfo()?;
        let controls = info.Controls()?;
        let playing = info.PlaybackStatus().is_ok_and(|status| status == Status::Playing);

        let timeline = session.GetTimelineProperties().ok().and_then(|timeline| {
            let start = timeline.StartTime().ok()?.Duration;
            let end = timeline.EndTime().ok()?.Duration;
            if end <= start {
                return None;
            }
            let position = timeline.Position().ok()?.Duration - start;
            // The position is as of LastUpdatedTime; age it so it lines up with `Instant::now()`.
            let updated = timeline.LastUpdatedTime().ok()?.UniversalTime;
            let age = ticks(now_ticks() - updated).min(Duration::from_secs(6 * 3600));
            let now = Instant::now();
            Some(Timeline {
                position: ticks(position),
                duration: ticks(end - start),
                sampled: now.checked_sub(age).unwrap_or(now),
            })
        });

        let same_track = last.is_some_and(|l| l.title == title && l.artist == artist && l.app_id == app_id);
        let existing_art = last.filter(|_| same_track).and_then(|l| l.art.as_ref());
        let art = if should_reuse_art(same_track, reread_art) {
            existing_art.cloned()
        } else {
            properties.Thumbnail().ok().and_then(|thumbnail| artwork(&thumbnail, existing_art))
        };

        Ok(Some(NowPlaying {
            app_id,
            title,
            artist,
            playing,
            can_previous: controls.IsPreviousEnabled().unwrap_or(false),
            can_next: controls.IsNextEnabled().unwrap_or(false),
            can_seek: controls.IsPlaybackPositionEnabled().unwrap_or(false),
            can_toggle: controls.IsPlayPauseToggleEnabled().unwrap_or(false),
            timeline,
            art,
        }))
    }

    /// Reads, decodes and scales the thumbnail (at most 4 MiB in; 192 px out) and takes its tint.
    fn artwork(thumbnail: &IRandomAccessStreamReference, existing: Option<&Artwork>) -> Option<Artwork> {
        const MAX_BYTES: u64 = 4 * 1024 * 1024;
        let stream = thumbnail.OpenReadAsync().ok()?.join().ok()?;
        let size = stream.Size().ok()?;
        if size == 0 || size > MAX_BYTES {
            return None;
        }
        let reader = DataReader::CreateDataReader(&stream).ok()?;
        reader.LoadAsync(size as u32).ok()?.join().ok()?;
        let mut bytes = vec![0u8; size as usize];
        reader.ReadBytes(&mut bytes).ok()?;

        decode_artwork_bytes(&bytes, existing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([220, 40, 60, 255]));
        let mut bytes = Vec::new();
        image.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    fn png_header_with_dimensions(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = tiny_png(1, 1);
        // PNG IHDR width is bytes 16..20, height is bytes 20..24.
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        bytes
    }

    #[test]
    fn timeline_advances_only_while_playing() {
        let sampled = Instant::now();
        let timeline = Timeline { position: Duration::from_secs(30), duration: Duration::from_secs(200), sampled };
        let later = sampled + Duration::from_secs(10);
        assert_eq!(timeline.position_at(later, true), Duration::from_secs(40));
        assert_eq!(timeline.position_at(later, false), Duration::from_secs(30));
        assert_eq!(timeline.position_at(sampled + Duration::from_secs(900), true), Duration::from_secs(200));
        assert!((timeline.progress_at(later, true) - 0.2).abs() < 1e-6);
        let empty = Timeline { duration: Duration::ZERO, ..timeline };
        assert_eq!(empty.progress_at(later, true), 0.);
    }

    #[test]
    fn times_read_like_a_player() {
        assert_eq!(format_time(Duration::from_secs(0)), "0:00");
        assert_eq!(format_time(Duration::from_secs(187)), "3:07");
        assert_eq!(format_time(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn players_get_readable_names() {
        assert_eq!(player_name("Spotify.exe"), "Spotify");
        assert_eq!(player_name("MSEdge"), "Microsoft Edge");
        assert_eq!(player_name(r"C:\Program Files\Google\Chrome\Application\chrome.exe"), "Chrome");
        assert_eq!(player_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "Media Player");
        assert_eq!(player_name("Contoso.Player_abc!App"), "App");
        assert_eq!(player_name("308046B0AF4A39CB"), "308046B0AF4A39CB");
    }

    #[test]
    fn art_tint_prefers_color_and_stays_readable() {
        // 90% neutral grey, 10% vivid red as contiguous blocks so step_by(3) samples both colors.
        // An unweighted average yields ~[137, 118, 119] (r - g ~= 19); saturation weighting lifts red far higher.
        let mut pixels = Vec::with_capacity(300 * 4);
        for _ in 0..270 {
            pixels.extend_from_slice(&[128, 128, 128, 255]);
        }
        for _ in 0..30 {
            pixels.extend_from_slice(&[220, 30, 40, 255]);
        }
        let [r, g, b] = art_tint(&pixels);
        assert!(r >= g.saturating_mul(2) && r >= b.saturating_mul(2), "saturation weighting should win: {r} {g} {b}");
        // Black art is lifted, white art is tamed.
        assert!(art_tint(&[0, 0, 0, 255].repeat(30)).iter().all(|&c| c <= 210));
        let white = art_tint(&[255, 255, 255, 255].repeat(30));
        assert!(white.iter().all(|&c| c <= 210), "{white:?}");
        let dark = art_tint(&[10, 20, 60, 255].repeat(30));
        assert!(dark.iter().copied().max().unwrap() >= 120, "{dark:?}");
        // Transparent art falls back to a neutral blue.
        assert_eq!(art_tint(&[0, 0, 0, 0].repeat(30)), [96, 120, 160]);
    }

    #[test]
    fn reread_art_always_rechecks_thumbnail() {
        assert!(should_reuse_art(true, false));
        assert!(!should_reuse_art(true, true));
        assert!(!should_reuse_art(false, false));
        assert!(!should_reuse_art(false, true));
    }

    #[test]
    fn retry_backoff_is_bounded_and_resets() {
        let mut backoff = RetryBackoff::default();
        let delays: Vec<_> = std::iter::from_fn(|| backoff.next_delay()).collect();
        assert_eq!(delays.len(), 5);
        assert_eq!(delays[0], Duration::from_millis(250));
        assert_eq!(delays[4], Duration::from_millis(4000));
        assert_eq!(backoff.next_delay(), None);
        backoff.reset();
        assert_eq!(backoff.next_delay(), Some(Duration::from_millis(250)));
    }

    #[test]
    fn artwork_decoding_enforces_dimension_limits_and_reuses_identical_bytes() {
        let small = tiny_png(16, 16);
        let first = decode_artwork_bytes(&small, None).expect("small png decodes");
        let reused = decode_artwork_bytes(&small, Some(&first)).expect("matching hash reuses");
        assert!(Arc::ptr_eq(&first.image, &reused.image));

        let huge = png_header_with_dimensions(MAX_ART_EDGE + 1, MAX_ART_EDGE + 1);
        assert!(decode_artwork_bytes(&huge, None).is_none(), "oversized dimensions must be rejected");
        assert!(decode_artwork_bytes(&[], None).is_none());
    }
}
