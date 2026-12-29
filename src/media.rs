use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::{Buffer, InputStreamOptions};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use crate::d2d::{decode_image_bytes_bgra, BgraImage};

#[derive(Clone, Default)]
pub struct MediaState {
    pub active: bool,
    pub title: String,
    pub artist: String,
    pub is_playing: bool,
    #[allow(dead_code)]
    pub source_app: String,
    pub cover: Option<BgraImage>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub updated_at: Option<Instant>,
}

impl MediaState {
    pub fn current_position_ms(&self) -> i64 {
        if self.duration_ms <= 0 {
            return 0;
        }
        let mut pos = self.position_ms;
        if self.is_playing {
            if let Some(t) = self.updated_at {
                pos += t.elapsed().as_millis() as i64;
            }
        }
        pos.clamp(0, self.duration_ms)
    }
}

#[derive(Clone)]
pub struct MediaService {
    state: Arc<Mutex<MediaState>>,
}

fn pick_best_session(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    if let Ok(list) = mgr.GetSessions() {
        let count = list.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(s) = list.GetAt(i) {
                let playing = s
                    .GetPlaybackInfo()
                    .and_then(|p| p.PlaybackStatus())
                    .map(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                    .unwrap_or(false);
                if playing {
                    return Some(s);
                }
            }
        }
    }
    mgr.GetCurrentSession().ok()
}

impl MediaService {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(MediaState::default()));
        let bg = state.clone();
        thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut mgr_opt: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
            let mut last_key = String::new();
            let mut cached_cover: Option<BgraImage> = None;
            let mut cover_refreshes_left: u8 = 0;

            loop {
                if mgr_opt.is_none() {
                    mgr_opt = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                        .and_then(|op| op.get())
                        .ok();
                }
                if let Some(ref mgr) = mgr_opt {
                    match poll_smtc(
                        mgr,
                        &mut last_key,
                        &mut cached_cover,
                        &mut cover_refreshes_left,
                    ) {
                        Some(next) => {
                            if let Ok(mut guard) = bg.lock() {
                                *guard = next;
                            }
                        }
                        None => {
                            if let Ok(mut guard) = bg.lock() {
                                *guard = MediaState::default();
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_millis(500));
            }
        });
        Self { state }
    }

    pub fn snapshot(&self) -> MediaState {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn prev_track(&self) {
        thread::spawn(|| {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.get())
            {
                if let Some(session) = pick_best_session(&mgr) {
                    let _ = session.TrySkipPreviousAsync().and_then(|op| op.get());
                }
            }
        });
    }

    pub fn toggle_play_pause(&self) {
        thread::spawn(|| {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.get())
            {
                if let Some(session) = pick_best_session(&mgr) {
                    let _ = session.TryTogglePlayPauseAsync().and_then(|op| op.get());
                }
            }
        });
    }

    pub fn next_track(&self) {
        thread::spawn(|| {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.get())
            {
                if let Some(session) = pick_best_session(&mgr) {
                    let _ = session.TrySkipNextAsync().and_then(|op| op.get());
                }
            }
        });
    }

    pub fn seek_to_ms(&self, pos_ms: i64) {
        let clamped = pos_ms.max(0);
        if let Ok(mut g) = self.state.lock() {
            if g.duration_ms > 0 {
                g.position_ms = clamped.min(g.duration_ms);
                g.updated_at = Some(Instant::now());
            }
        }
        let ticks = clamped * 10_000;
        thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.get())
            {
                if let Some(session) = pick_best_session(&mgr) {
                    let _ = session
                        .TryChangePlaybackPositionAsync(ticks)
                        .and_then(|op| op.get());
                }
            }
        });
    }
}

fn read_thumbnail(
    props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> Option<BgraImage> {
    let thumb_ref = props.Thumbnail().ok()?;
    let stream = thumb_ref.OpenReadAsync().ok()?.get().ok()?;
    let sz = stream.Size().ok()?.min(2 * 1024 * 1024) as u32;
    if sz == 0 {
        return None;
    }
    let buf = Buffer::Create(sz).ok()?;
    let read_buf = stream
        .ReadAsync(&buf, sz, InputStreamOptions::None)
        .ok()?
        .get()
        .ok()?;
    let len = read_buf.Length().ok()? as usize;
    if len == 0 {
        return None;
    }
    let reader = windows::Storage::Streams::DataReader::FromBuffer(&read_buf).ok()?;
    let mut bytes = vec![0u8; len];
    reader.ReadBytes(&mut bytes).ok()?;
    decode_image_bytes_bgra(&bytes)
}

fn poll_smtc(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
    last_key: &mut String,
    cached_cover: &mut Option<BgraImage>,
    cover_refreshes_left: &mut u8,
) -> Option<MediaState> {
    let session = pick_best_session(mgr)?;

    let is_playing = session
        .GetPlaybackInfo()
        .and_then(|p| p.PlaybackStatus())
        .map(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        .unwrap_or(false);

    let (position_ms, duration_ms) = session
        .GetTimelineProperties()
        .ok()
        .map(|tl| {
            let pos = tl.Position().map(|d| d.Duration / 10_000).unwrap_or(0);
            let dur = tl.EndTime().map(|d| d.Duration / 10_000).unwrap_or(0);
            (pos.max(0), dur.max(0))
        })
        .unwrap_or((0, 0));

    let source_app = session
        .SourceAppUserModelId()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();

    let props = session.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let title = props.Title().map(|s| s.to_string_lossy()).unwrap_or_default();
    let artist = props.Artist().map(|s| s.to_string_lossy()).unwrap_or_default();

    if title.trim().is_empty() && artist.trim().is_empty() {
        return None;
    }

    let key = format!("{source_app}|{title}|{artist}");
    if key != *last_key {
        *last_key = key;
        *cached_cover = read_thumbnail(&props);
        // Many players (e.g. NetEase Cloud Music) push updated cover art 300-1000ms after title change
        *cover_refreshes_left = 4;
    } else if *cover_refreshes_left > 0 {
        *cover_refreshes_left -= 1;
        if let Some(fresh) = read_thumbnail(&props) {
            *cached_cover = Some(fresh);
        }
    }

    Some(MediaState {
        active: true,
        title,
        artist,
        is_playing,
        source_app,
        cover: cached_cover.clone(),
        position_ms,
        duration_ms,
        updated_at: Some(Instant::now()),
    })
}
