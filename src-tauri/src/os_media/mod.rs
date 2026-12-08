//! OS media controls integration (Windows SMTC, Linux MPRIS D-Bus).

/// User action received from OS media keys or system transport controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsMediaAction {
    /// Start or resume playback.
    Play,
    /// Pause playback.
    Pause,
    /// Toggle play/pause state.
    Toggle,
    /// Advance to the next track.
    Next,
    /// Return to the previous track.
    Previous,
    /// Seek to an absolute timestamp in milliseconds.
    SeekTo(u64),
    /// Stop playback.
    Stop,
}

#[cfg(not(target_os = "android"))]
mod desktop {
    use std::sync::mpsc::{self as std_mpsc, Sender};
    use std::time::Duration;

    #[cfg(target_os = "windows")]
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use souvlaki::{
        MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
        PlatformConfig,
    };
    use tokio::sync::mpsc;
    use tracing::warn;

    use radio_core::models::{PlaybackStatus, PlayerStateDto};

    use super::OsMediaAction;

    struct TrackSnapshot {
        id: String,
        title: String,
        artist: String,
        cover_url: Option<String>,
        duration_ms: u64,
    }

    struct StateUpdate {
        track: Option<TrackSnapshot>,
        status: PlaybackStatus,
        position_ms: u64,
    }

    /// Thread-safe handle forwarding player state to `souvlaki` and events back to Tokio.
    pub struct OsMediaBridge {
        tx: Option<Sender<StateUpdate>>,
    }

    impl OsMediaBridge {
        /// Initializes desktop SMTC/MPRIS controls when a platform window handle is available.
        pub fn new(
            window: Option<&tauri::WebviewWindow>,
            action_tx: mpsc::UnboundedSender<OsMediaAction>,
        ) -> Self {
            let raw_hwnd = extract_hwnd_addr(window);
            let (tx, rx) = std_mpsc::channel::<StateUpdate>();

            let spawned = std::thread::Builder::new()
                .name("os-media-controls".to_owned())
                .spawn(move || {
                    run_controls_loop(raw_hwnd, rx, action_tx);
                });

            match spawned {
                Ok(_) => Self { tx: Some(tx) },
                Err(err) => {
                    warn!("failed to spawn OS media thread: {err}");
                    Self { tx: None }
                }
            }
        }

        /// Publishes the latest [`PlayerStateDto`] metadata and playback status to the OS.
        pub fn sync_state(&self, state: &PlayerStateDto) {
            let Some(tx) = &self.tx else {
                return;
            };
            let track = state.current_track.as_ref().map(|t| TrackSnapshot {
                id: t.id.clone(),
                title: t.title.clone(),
                artist: t.artist_names.clone(),
                cover_url: t.cover_url.clone(),
                duration_ms: t.duration_ms,
            });
            let _ = tx.send(StateUpdate {
                track,
                status: state.status,
                position_ms: state.position_ms,
            });
        }
    }

    #[cfg(target_os = "windows")]
    fn extract_hwnd_addr(window: Option<&tauri::WebviewWindow>) -> Option<usize> {
        let win = window?;
        let handle = win.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as usize),
            _ => None,
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn extract_hwnd_addr(window: Option<&tauri::WebviewWindow>) -> Option<usize> {
        let _ = window;
        None
    }

    fn run_controls_loop(
        raw_hwnd: Option<usize>,
        rx: std_mpsc::Receiver<StateUpdate>,
        action_tx: mpsc::UnboundedSender<OsMediaAction>,
    ) {
        #[cfg(target_os = "windows")]
        let hwnd = raw_hwnd.map(|addr| addr as *mut std::ffi::c_void);
        #[cfg(not(target_os = "windows"))]
        let hwnd = {
            let _ = raw_hwnd;
            None
        };

        let config = PlatformConfig {
            dbus_name: "intergalactic_radio",
            display_name: "Intergalactic Radio",
            hwnd,
        };

        let mut controls = match MediaControls::new(config) {
            Ok(c) => c,
            Err(err) => {
                warn!("OS media controls unavailable in this environment: {err:?}");
                while rx.recv().is_ok() {}
                return;
            }
        };

        if let Err(err) = controls.attach(move |event: MediaControlEvent| {
            let mapped = match event {
                MediaControlEvent::Play => Some(OsMediaAction::Play),
                MediaControlEvent::Pause => Some(OsMediaAction::Pause),
                MediaControlEvent::Toggle => Some(OsMediaAction::Toggle),
                MediaControlEvent::Next => Some(OsMediaAction::Next),
                MediaControlEvent::Previous => Some(OsMediaAction::Previous),
                MediaControlEvent::Stop => Some(OsMediaAction::Stop),
                MediaControlEvent::SetPosition(pos) => {
                    let ms = u64::try_from(pos.0.as_millis()).unwrap_or(u64::MAX);
                    Some(OsMediaAction::SeekTo(ms))
                }
                _ => None,
            };
            if let Some(action) = mapped {
                let _ = action_tx.send(action);
            }
        }) {
            warn!("failed to attach OS media listener: {err:?}");
        }

        let mut last_track_id: Option<String> = None;
        while let Ok(update) = rx.recv() {
            if let Some(track) = &update.track {
                if last_track_id.as_deref() != Some(track.id.as_str()) {
                    let duration =
                        (track.duration_ms > 0).then(|| Duration::from_millis(track.duration_ms));
                    let _ = controls.set_metadata(MediaMetadata {
                        title: Some(&track.title),
                        artist: (!track.artist.is_empty()).then_some(track.artist.as_str()),
                        album: None,
                        cover_url: track.cover_url.as_deref(),
                        duration,
                    });
                    last_track_id = Some(track.id.clone());
                }
            } else if last_track_id.is_some() {
                let _ = controls.set_metadata(MediaMetadata::default());
                last_track_id = None;
            }

            let progress = Some(MediaPosition(Duration::from_millis(update.position_ms)));
            let playback = match update.status {
                PlaybackStatus::Playing | PlaybackStatus::Buffering => {
                    MediaPlayback::Playing { progress }
                }
                PlaybackStatus::Paused => MediaPlayback::Paused { progress },
                PlaybackStatus::Stopped => MediaPlayback::Stopped,
            };
            let _ = controls.set_playback(playback);
        }
    }
}

#[cfg(target_os = "android")]
mod android {
    use tokio::sync::mpsc;

    use radio_core::models::{PlaybackStatus, PlayerStateDto};

    use super::OsMediaAction;

    /// Android background `MediaSession` & Foreground Service notification bridge.
    pub struct OsMediaBridge;

    impl OsMediaBridge {
        /// Creates a media bridge wired to Android's native `RadioMediaService`.
        pub fn new(
            _window: Option<&tauri::WebviewWindow>,
            _action_tx: mpsc::UnboundedSender<OsMediaAction>,
        ) -> Self {
            Self
        }

        /// Publishes metadata and transport state to the Android Foreground Service notification.
        pub fn sync_state(&self, state: &PlayerStateDto) {
            let (title, artist, duration_ms) = match &state.current_track {
                Some(t) => (t.title.as_str(), t.artist_names.as_str(), t.duration_ms),
                None => ("Межгалактическое радио", "", 0),
            };
            let playing = matches!(
                state.status,
                PlaybackStatus::Playing | PlaybackStatus::Buffering
            );
            crate::android_media::update_metadata(
                title,
                artist,
                duration_ms,
                playing,
                state.position_ms,
            );
        }
    }
}

#[cfg(not(target_os = "android"))]
pub use desktop::OsMediaBridge;

#[cfg(target_os = "android")]
pub use android::OsMediaBridge;
