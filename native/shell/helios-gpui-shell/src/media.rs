//! Now playing: whatever reports to Windows' media controls (Spotify, browsers, Media Player, …), read through the
//! Global System Media Transport Controls (GSMTC) session manager.
//!
//! One worker thread owns every WinRT object. It sleeps on a channel and wakes only when Windows raises an event
//! (the current session, its track, its playback state or its timeline changed) or when the desktop sends a
//! command. Cover art is decoded there, once per track, scaled down and tinted, so painting never decodes.
//! The pure rules at the top (timeline maths, names, the art tint) are what the tests cover.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::RenderImage;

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

/// What the desktop can ask the player to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    TogglePlay,
    Next,
    Previous,
}

#[cfg(windows)]
pub use imp::{MediaHandle, start};

#[cfg(windows)]
mod imp {
    use std::hash::{Hash, Hasher};
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use futures::channel::mpsc::UnboundedSender;
    use gpui::RenderImage;
    use smallvec::smallvec;
    use windows::Foundation::TypedEventHandler;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    use super::{Artwork, MediaCommand, NowPlaying, Timeline, art_tint};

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
        pub fn send(&self, command: MediaCommand) {
            let _ = self.wake.send(Wake::Command(command));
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
        let playback = session.PlaybackInfoChanged(&handler(events, || Wake::Playback))?;
        let timeline = session.TimelinePropertiesChanged(&handler(events, || Wake::Playback))?;
        Ok(Bound { session, tokens: [media, playback, timeline] })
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
        loop {
            if rebind {
                if let Some(old) = bound.take() {
                    old.unbind();
                }
                bound = manager.GetCurrentSession().ok().and_then(|session| bind(session, events).ok());
                reread_art = true;
            }
            let snapshot = bound.as_ref().and_then(|b| read(&b.session, last.as_ref(), reread_art));
            if snapshot != last {
                if updates.unbounded_send(snapshot.clone()).is_err() {
                    break;
                }
                last = snapshot;
            }

            // Sleep until Windows or the desktop has something. Players fire events in bursts, so take a burst once.
            let Ok(first) = wakes.recv() else { break };
            (rebind, reread_art) = (false, false);
            let mut pending = vec![first];
            std::thread::sleep(Duration::from_millis(60));
            pending.extend(wakes.try_iter());
            for wake in pending {
                match wake {
                    Wake::Session => rebind = true,
                    Wake::Track => reread_art = true,
                    Wake::Playback => {}
                    Wake::Command(command) => {
                        if let Some(b) = &bound {
                            run_command(&b.session, command);
                        }
                    }
                }
            }
            if updates.is_closed() {
                break;
            }
        }
        if let Some(old) = bound.take() {
            old.unbind();
        }
        let _ = manager.RemoveCurrentSessionChanged(session_token);
        Ok(())
    }

    fn run_command(session: &Session, command: MediaCommand) {
        let operation = match command {
            MediaCommand::TogglePlay => session.TryTogglePlayPauseAsync(),
            MediaCommand::Next => session.TrySkipNextAsync(),
            MediaCommand::Previous => session.TrySkipPreviousAsync(),
        };
        if let Ok(operation) = operation {
            let _ = operation.join();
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

    fn read(session: &Session, last: Option<&NowPlaying>, reread_art: bool) -> Option<NowPlaying> {
        let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let title = properties.Title().map(|s| s.to_string()).unwrap_or_default();
        let artist = properties.Artist().map(|s| s.to_string()).unwrap_or_default();
        if title.is_empty() && artist.is_empty() {
            return None;
        }
        let app_id = session.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
        let info = session.GetPlaybackInfo().ok()?;
        let controls = info.Controls().ok()?;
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
        let art = match last {
            // The same track keeps its art unless the player announced new properties and had none before.
            Some(l) if same_track && (!reread_art || l.art.is_some()) => l.art.clone(),
            _ => properties.Thumbnail().ok().and_then(|thumbnail| artwork(&thumbnail)),
        };

        Some(NowPlaying {
            app_id,
            title,
            artist,
            playing,
            can_previous: controls.IsPreviousEnabled().unwrap_or(false),
            can_next: controls.IsNextEnabled().unwrap_or(false),
            can_toggle: controls.IsPlayPauseToggleEnabled().unwrap_or(false),
            timeline,
            art,
        })
    }

    /// Reads, decodes and scales the thumbnail (at most 4 MiB in; 192 px out) and takes its tint.
    fn artwork(thumbnail: &IRandomAccessStreamReference) -> Option<Artwork> {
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

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        let key = hasher.finish();

        let mut rgba = image::load_from_memory(&bytes).ok()?.thumbnail(192, 192).to_rgba8();
        let tint = art_tint(rgba.as_raw());
        // GPUI paints BGRA.
        for pixel in rgba.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Some(Artwork { image: Arc::new(RenderImage::new(smallvec![image::Frame::new(rgba)])), tint, key })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // Mostly grey with a red patch: the red wins.
        let mut pixels = Vec::new();
        for i in 0..300 {
            let p = if i % 3 == 0 { [220, 30, 40, 255] } else { [128, 128, 128, 255] };
            pixels.extend_from_slice(&p);
        }
        let [r, g, b] = art_tint(&pixels);
        assert!(r > g && r > b, "{r} {g} {b}");
        // Black art is lifted, white art is tamed.
        assert!(art_tint(&[0, 0, 0, 255].repeat(30)).iter().all(|&c| c <= 210));
        let white = art_tint(&[255, 255, 255, 255].repeat(30));
        assert!(white.iter().all(|&c| c <= 210), "{white:?}");
        let dark = art_tint(&[10, 20, 60, 255].repeat(30));
        assert!(dark.iter().copied().max().unwrap() >= 120, "{dark:?}");
        // Transparent art falls back to a neutral blue.
        assert_eq!(art_tint(&[0, 0, 0, 0].repeat(30)), [96, 120, 160]);
    }
}
