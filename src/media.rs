use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

#[derive(Debug, Clone, Default)]
pub struct MediaState {
    pub active: bool,
    pub title: String,
    pub artist: String,
    pub is_playing: bool,
    pub source_app: String,
}

#[derive(Clone)]
pub struct MediaService {
    state: Arc<Mutex<MediaState>>,
}

impl MediaService {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(MediaState::default()));
        let bg = state.clone();
        thread::spawn(move || loop {
            let next = poll_smtc();
            if let Ok(mut guard) = bg.lock() {
                *guard = next;
            }
            thread::sleep(Duration::from_millis(900));
        });
        Self { state }
    }

    pub fn snapshot(&self) -> MediaState {
        self.state.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn prev_track(&self) {
        thread::spawn(|| {
            if let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.get())
            {
                if let Ok(session) = mgr.GetCurrentSession() {
                    let _ = session.TrySkipPreviousAsync().and_then(|op| op.get());
                }
            }
        });
    }

    pub fn toggle_play_pause(&self) {
        thread::spawn(|| {
            if let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.get())
            {
                if let Ok(session) = mgr.GetCurrentSession() {
                    let _ = session.TryTogglePlayPauseAsync().and_then(|op| op.get());
                }
            }
        });
    }

    pub fn next_track(&self) {
        thread::spawn(|| {
            if let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.get())
            {
                if let Ok(session) = mgr.GetCurrentSession() {
                    let _ = session.TrySkipNextAsync().and_then(|op| op.get());
                }
            }
        });
    }
}

fn poll_smtc() -> MediaState {
    let mgr = match GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .and_then(|op| op.get())
    {
        Ok(m) => m,
        Err(_) => return MediaState::default(),
    };
    let session = match mgr.GetCurrentSession() {
        Ok(s) => s,
        Err(_) => return MediaState::default(),
    };

    let is_playing = session
        .GetPlaybackInfo()
        .and_then(|p| p.PlaybackStatus())
        .map(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        .unwrap_or(false);

    let source_app = session
        .SourceAppUserModelId()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();

    let props = match session.TryGetMediaPropertiesAsync().and_then(|op| op.get()) {
        Ok(p) => p,
        Err(_) => return MediaState::default(),
    };

    let title = props.Title().map(|s| s.to_string_lossy()).unwrap_or_default();
    let artist = props.Artist().map(|s| s.to_string_lossy()).unwrap_or_default();

    if title.trim().is_empty() && artist.trim().is_empty() {
        return MediaState::default();
    }

    MediaState {
        active: true,
        title,
        artist,
        is_playing,
        source_app,
    }
}
