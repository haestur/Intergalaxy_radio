//! Unified playback queue, audio sink abstraction, 10s pre-buffering, and source fallback.

use std::collections::HashMap;

use async_trait::async_trait;
use tracing::warn;

use crate::error::PlayerError;
use crate::models::{
    CanonicalTrack, PlaybackStatus, PlayerStateDto, ProviderId, StreamPayload, TrackSourceInfo,
    WebPlaybackInfo,
};
use crate::providers::ProviderRegistry;

/// Remaining duration threshold (10 seconds) for pre-buffering the next track in queue.
pub const PREBUFFER_THRESHOLD_MS: u64 = 10_000;

/// Platform-agnostic audio output abstraction injected into `radio-core`.
#[async_trait]
pub trait AudioSink: Send + Sync {
    /// Starts playback of a resolved direct stream payload.
    ///
    /// Returns `Ok(None)` when playback is handled natively in Rust (e.g. `rodio`) or
    /// `Ok(Some(local_url))` when the WebView audio element should stream from a local proxy.
    async fn play_direct(&self, payload: &StreamPayload) -> Result<Option<String>, PlayerError>;

    /// Pauses current playback.
    async fn pause(&self) -> Result<(), PlayerError>;

    /// Resumes paused playback.
    async fn resume(&self) -> Result<(), PlayerError>;

    /// Seeks to the requested position in milliseconds.
    async fn seek(&self, position_ms: u64) -> Result<(), PlayerError>;

    /// Sets normalized volume (`0.0..=1.0`).
    async fn set_volume(&self, volume: f32) -> Result<(), PlayerError>;

    /// Stops active audio output cleanly.
    async fn stop(&self) -> Result<(), PlayerError> {
        Ok(())
    }

    /// Queries the active audio backend for elapsed position in milliseconds.
    async fn position_ms(&self) -> Option<u64> {
        None
    }

    /// Returns true when the active native backend finished playing the current item.
    async fn is_finished(&self) -> bool {
        false
    }
}

/// No-op [`AudioSink`] implementation for headless tests.
#[derive(Debug, Default)]
pub struct NullAudioSink;

#[async_trait]
impl AudioSink for NullAudioSink {
    async fn play_direct(&self, _payload: &StreamPayload) -> Result<Option<String>, PlayerError> {
        Ok(None)
    }

    async fn pause(&self) -> Result<(), PlayerError> {
        Ok(())
    }

    async fn resume(&self) -> Result<(), PlayerError> {
        Ok(())
    }

    async fn seek(&self, _position_ms: u64) -> Result<(), PlayerError> {
        Ok(())
    }

    async fn set_volume(&self, _volume: f32) -> Result<(), PlayerError> {
        Ok(())
    }
}

/// Manages unified playback state, queue navigation, 10s pre-buffering, and fallback.
#[derive(Debug, Default, Clone)]
pub struct PlayerController {
    state: PlayerStateDto,
    global_preferred_provider: Option<ProviderId>,
    preferred_overrides: HashMap<String, ProviderId>,
    prebuffered: HashMap<(String, ProviderId), StreamPayload>,
}

impl PlayerController {
    /// Creates a stopped player controller with default volume.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the global fallback preferred provider used when a track has no explicit override.
    pub fn set_global_preferred_provider(&mut self, provider: Option<ProviderId>) {
        self.global_preferred_provider = provider;
        self.prebuffered.clear();
    }

    /// Returns a cloned snapshot of the current player state.
    #[must_use]
    pub fn state(&self) -> PlayerStateDto {
        self.state.clone()
    }

    /// Updates output volume clamped to `0.0..=1.0`.
    pub fn set_volume(&mut self, volume: f32) -> PlayerStateDto {
        self.state.volume = volume.clamp(0.0, 1.0);
        self.state.clone()
    }

    /// Updates output volume both in state and on the [`AudioSink`].
    pub async fn set_volume_with_sink(
        &mut self,
        sink: &dyn AudioSink,
        volume: f32,
    ) -> Result<PlayerStateDto, PlayerError> {
        let clamped = volume.clamp(0.0, 1.0);
        sink.set_volume(clamped).await?;
        self.state.volume = clamped;
        Ok(self.state.clone())
    }

    /// Loads a queue of canonical tracks and starts playback at `start_index`.
    pub async fn play_tracks(
        &mut self,
        sink: &dyn AudioSink,
        registry: &ProviderRegistry,
        tracks: Vec<CanonicalTrack>,
        start_index: usize,
        preferred_provider: Option<ProviderId>,
    ) -> Result<PlayerStateDto, PlayerError> {
        self.play_tracks_with_preferences(
            sink,
            registry,
            tracks,
            start_index,
            preferred_provider,
            HashMap::new(),
        )
        .await
    }

    /// Loads a queue of canonical tracks with optional per-track preferred provider overrides.
    pub async fn play_tracks_with_preferences(
        &mut self,
        sink: &dyn AudioSink,
        registry: &ProviderRegistry,
        tracks: Vec<CanonicalTrack>,
        start_index: usize,
        preferred_provider: Option<ProviderId>,
        per_track_preferences: HashMap<String, ProviderId>,
    ) -> Result<PlayerStateDto, PlayerError> {
        if tracks.is_empty() || start_index >= tracks.len() {
            return Err(PlayerError::InvalidQueue(
                "queue is empty or start_index is out of bounds".to_owned(),
            ));
        }

        self.preferred_overrides.clear();
        for (tid, prov) in per_track_preferences {
            self.preferred_overrides.insert(tid, prov);
        }
        if let Some(pref) = preferred_provider {
            self.preferred_overrides
                .insert(tracks[start_index].id.clone(), pref);
        }

        self.state.queue_track_ids = tracks.iter().map(|t| t.id.clone()).collect();
        self.state.queue_tracks = tracks;
        self.state.current_index = Some(start_index);
        self.state.position_ms = 0;
        self.state.fallback_notice = None;
        self.prebuffered.clear();

        self.start_current_track(sink, registry, None).await
    }

    /// Manually selects a preferred source for `track_id` and restarts playback if active.
    pub async fn select_source(
        &mut self,
        sink: &dyn AudioSink,
        registry: &ProviderRegistry,
        track_id: &str,
        provider: ProviderId,
    ) -> Result<PlayerStateDto, PlayerError> {
        self.preferred_overrides
            .insert(track_id.to_owned(), provider);
        self.prebuffered.retain(|(tid, _), _| tid != track_id);
        let is_current = self
            .state
            .current_track
            .as_ref()
            .is_some_and(|t| t.id == track_id);
        if is_current {
            self.state.position_ms = 0;
            self.state.fallback_notice = None;
            return self.start_current_track(sink, registry, None).await;
        }
        Ok(self.state.clone())
    }

    /// Stops playback cleanly and resets active stream/webPlayback handles while keeping the queue.
    pub async fn stop(&mut self, sink: &dyn AudioSink) -> Result<PlayerStateDto, PlayerError> {
        let _ = sink.stop().await;
        self.state.status = PlaybackStatus::Stopped;
        self.state.position_ms = 0;
        self.state.active_stream_url = None;
        self.state.web_playback = None;
        Ok(self.state.clone())
    }

    /// Toggles between `Playing` and `Paused` (and can restart a `Stopped` track if registry is given).
    pub async fn toggle_pause(
        &mut self,
        sink: &dyn AudioSink,
    ) -> Result<PlayerStateDto, PlayerError> {
        match self.state.status {
            PlaybackStatus::Playing | PlaybackStatus::Buffering => {
                sink.pause().await?;
                self.state.status = PlaybackStatus::Paused;
            }
            PlaybackStatus::Paused => {
                sink.resume().await?;
                self.state.status = PlaybackStatus::Playing;
            }
            PlaybackStatus::Stopped => {
                return Err(PlayerError::InvalidQueue(
                    "nothing is loaded to pause or resume".to_owned(),
                ));
            }
        }
        Ok(self.state.clone())
    }

    /// Toggles play/pause, restarting the current queued track if currently `Stopped`.
    pub async fn toggle_pause_or_restart(
        &mut self,
        sink: &dyn AudioSink,
        registry: &ProviderRegistry,
    ) -> Result<PlayerStateDto, PlayerError> {
        if self.state.status == PlaybackStatus::Stopped && self.state.current_index.is_some() {
            self.state.position_ms = 0;
            self.state.fallback_notice = None;
            return self.start_current_track(sink, registry, None).await;
        }
        self.toggle_pause(sink).await
    }

    /// Reports a runtime playback failure for `failed_provider` (e.g. WebView/IFrame error)
    /// and attempts automatic fallback to the next available source for the current track.
    pub async fn report_runtime_failure(
        &mut self,
        sink: &dyn AudioSink,
        registry: &ProviderRegistry,
        failed_provider: ProviderId,
    ) -> Result<PlayerStateDto, PlayerError> {
        if self.state.current_index.is_none() {
            return Err(PlayerError::InvalidQueue("no active track".to_owned()));
        }
        self.start_current_track(sink, registry, Some(failed_provider))
            .await
    }

    /// Advances to the next track in the queue (if available) and starts playback.
    pub async fn next(
        &mut self,
        sink: &dyn AudioSink,
        registry: &ProviderRegistry,
    ) -> Result<PlayerStateDto, PlayerError> {
        let Some(idx) = self.state.current_index else {
            return Err(PlayerError::InvalidQueue(
                "playback queue is empty".to_owned(),
            ));
        };
        let next_idx = idx + 1;
        if next_idx >= self.state.queue_tracks.len() {
            return self.stop(sink).await;
        }

        self.state.current_index = Some(next_idx);
        self.state.position_ms = 0;
        self.state.fallback_notice = None;
        self.start_current_track(sink, registry, None).await
    }

    /// Returns to the previous track in the queue (or restarts if past 3 seconds).
    pub async fn previous(
        &mut self,
        sink: &dyn AudioSink,
        registry: &ProviderRegistry,
    ) -> Result<PlayerStateDto, PlayerError> {
        let Some(idx) = self.state.current_index else {
            return Err(PlayerError::InvalidQueue(
                "playback queue is empty".to_owned(),
            ));
        };

        if self.state.position_ms > 3000 || idx == 0 {
            return self.seek(sink, 0).await;
        }

        self.state.current_index = Some(idx - 1);
        self.state.position_ms = 0;
        self.state.fallback_notice = None;
        self.start_current_track(sink, registry, None).await
    }

    /// Seeks playback to `position_ms`.
    pub async fn seek(
        &mut self,
        sink: &dyn AudioSink,
        position_ms: u64,
    ) -> Result<PlayerStateDto, PlayerError> {
        let clamped = self
            .state
            .current_track
            .as_ref()
            .filter(|t| t.duration_ms > 0)
            .map_or(position_ms, |t| position_ms.min(t.duration_ms));
        if self.state.active_stream_url.is_none() && self.state.web_playback.is_none() {
            sink.seek(clamped).await?;
        }
        self.state.position_ms = clamped;
        Ok(self.state.clone())
    }

    /// Updates elapsed position (from native or WebView ticker) and returns whether
    /// pre-buffering should run now.
    pub fn update_position(&mut self, position_ms: u64) -> bool {
        self.state.position_ms = position_ms;
        self.should_prebuffer()
    }

    /// Returns `true` when <= 10 seconds remain on the active track and the next track
    /// has not yet been pre-buffered.
    #[must_use]
    pub fn should_prebuffer(&self) -> bool {
        if self.state.status != PlaybackStatus::Playing {
            return false;
        }
        let Some(idx) = self.state.current_index else {
            return false;
        };
        let Some(current) = self.state.current_track.as_ref() else {
            return false;
        };
        let Some(next_track) = self.state.queue_tracks.get(idx + 1) else {
            return false;
        };
        if current.duration_ms == 0
            || current.duration_ms.saturating_sub(self.state.position_ms) > PREBUFFER_THRESHOLD_MS
        {
            return false;
        }
        !self
            .prebuffered
            .keys()
            .any(|(tid, _)| tid == &next_track.id)
    }

    /// Returns the next track ID and ordered source candidates for lock-free pre-buffering.
    #[must_use]
    pub fn next_prebuffer_plan(&self) -> Option<(String, Vec<TrackSourceInfo>)> {
        let idx = self.state.current_index?;
        let next_track = self.state.queue_tracks.get(idx + 1)?;
        let pref = self
            .preferred_overrides
            .get(&next_track.id)
            .copied()
            .or(self.global_preferred_provider);
        let candidates = ordered_sources(next_track, pref);
        Some((next_track.id.clone(), candidates))
    }

    /// Stores a pre-resolved stream payload for `(track_id, provider)`.
    pub fn store_prebuffered(
        &mut self,
        track_id: String,
        provider: ProviderId,
        payload: StreamPayload,
    ) {
        self.prebuffered.insert((track_id, provider), payload);
    }

    /// Pre-resolves the stream payload for the next queued track into `self.prebuffered`.
    pub async fn prebuffer_next(&mut self, registry: &ProviderRegistry) -> bool {
        let Some((next_track_id, candidates)) = self.next_prebuffer_plan() else {
            return false;
        };
        for src in candidates {
            if self
                .prebuffered
                .contains_key(&(next_track_id.clone(), src.provider))
            {
                return true;
            }
            let Some(adapter) = registry.get(src.provider) else {
                continue;
            };
            if let Ok(payload) = adapter.get_stream(&src.external_id).await {
                self.prebuffered
                    .insert((next_track_id.clone(), src.provider), payload);
                return true;
            }
        }
        false
    }

    async fn start_current_track(
        &mut self,
        sink: &dyn AudioSink,
        registry: &ProviderRegistry,
        skip_provider: Option<ProviderId>,
    ) -> Result<PlayerStateDto, PlayerError> {
        let Some(idx) = self.state.current_index else {
            return Err(PlayerError::InvalidQueue(
                "no current track index".to_owned(),
            ));
        };
        let Some(track) = self.state.queue_tracks.get(idx).cloned() else {
            return Err(PlayerError::InvalidQueue(
                "track index out of bounds".to_owned(),
            ));
        };

        let preferred = self
            .preferred_overrides
            .get(&track.id)
            .copied()
            .or(self.global_preferred_provider);
        let candidates: Vec<TrackSourceInfo> = ordered_sources(&track, preferred)
            .into_iter()
            .filter(|s| skip_provider != Some(s.provider))
            .collect();
        if candidates.is_empty() {
            let _ = sink.stop().await;
            self.state.status = PlaybackStatus::Stopped;
            self.state.current_track = Some(track.clone());
            self.state.active_provider = None;
            self.state.active_stream_url = None;
            self.state.web_playback = None;
            return Err(PlayerError::NoPlayableSource { track_id: track.id });
        }

        let mut first_failed: Option<ProviderId> = skip_provider;
        for src in candidates {
            let Some(adapter) = registry.get(src.provider) else {
                first_failed.get_or_insert(src.provider);
                continue;
            };

            let payload =
                if let Some(cached) = self.prebuffered.remove(&(track.id.clone(), src.provider)) {
                    cached
                } else {
                    match adapter.get_stream(&src.external_id).await {
                        Ok(p) => p,
                        Err(err) => {
                            warn!(
                                provider = %src.provider,
                                error = %err,
                                "stream resolution failed, trying fallback source"
                            );
                            first_failed.get_or_insert(src.provider);
                            continue;
                        }
                    }
                };

            match payload {
                StreamPayload::DirectUrl { .. } => {
                    let _ = sink.set_volume(self.state.volume).await;
                    match sink.play_direct(&payload).await {
                        Ok(maybe_proxy_url) => {
                            self.state.status = PlaybackStatus::Playing;
                            self.state.current_track = Some(track);
                            self.state.active_provider = Some(src.provider);
                            self.state.active_stream_url = maybe_proxy_url;
                            self.state.web_playback = None;
                            self.state.position_ms = 0;
                            self.state.fallback_notice = first_failed.map(|failed| {
                                format!(
                                    "Источник {} недоступен, переключено на {}",
                                    provider_code(failed),
                                    provider_code(src.provider)
                                )
                            });
                            return Ok(self.state.clone());
                        }
                        Err(err) => {
                            warn!(
                                provider = %src.provider,
                                error = %err,
                                "audio sink failed, trying fallback source"
                            );
                            first_failed.get_or_insert(src.provider);
                        }
                    }
                }
                StreamPayload::WebPlayback {
                    provider,
                    external_id,
                    access_token,
                } => {
                    let _ = sink.stop().await;
                    self.state.status = PlaybackStatus::Playing;
                    self.state.current_track = Some(track);
                    self.state.active_provider = Some(provider);
                    self.state.active_stream_url = None;
                    self.state.web_playback = Some(WebPlaybackInfo {
                        provider,
                        external_id,
                        access_token,
                    });
                    self.state.position_ms = 0;
                    self.state.fallback_notice = first_failed.map(|failed| {
                        format!(
                            "Источник {} недоступен, переключено на {}",
                            provider_code(failed),
                            provider_code(provider)
                        )
                    });
                    return Ok(self.state.clone());
                }
            }
        }

        let _ = sink.stop().await;
        self.state.status = PlaybackStatus::Stopped;
        self.state.current_track = Some(track.clone());
        self.state.active_provider = None;
        self.state.active_stream_url = None;
        self.state.web_playback = None;
        Err(PlayerError::NoPlayableSource { track_id: track.id })
    }
}

fn provider_code(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Yandex => "YM",
        ProviderId::Vk => "VK",
        ProviderId::Ytmusic => "YT",
        ProviderId::Spotify => "SP",
        ProviderId::Soundcloud => "SC",
        ProviderId::Apple => "AM",
    }
}

fn quality_rank(label: Option<&str>) -> u8 {
    let Some(raw) = label else {
        return 1;
    };
    let lower = raw.to_ascii_lowercase();
    if lower.contains("flac") {
        5
    } else if lower.contains("opus") || lower.contains("320") {
        4
    } else if lower.contains("256") || lower.contains("aac") {
        3
    } else if lower.contains("192") {
        2
    } else {
        1
    }
}

/// Orders playable sources for a track, putting `preferred` first and sorting the rest
/// by stream quality priority.
#[must_use]
pub fn ordered_sources(
    track: &CanonicalTrack,
    preferred: Option<ProviderId>,
) -> Vec<TrackSourceInfo> {
    let mut available: Vec<TrackSourceInfo> = track
        .sources
        .iter()
        .filter(|s| s.is_available)
        .cloned()
        .collect();
    available.sort_by(|a, b| {
        let a_pref = preferred.is_some_and(|p| p == a.provider);
        let b_pref = preferred.is_some_and(|p| p == b.provider);
        b_pref.cmp(&a_pref).then_with(|| {
            quality_rank(b.stream_quality.as_deref())
                .cmp(&quality_rank(a.stream_quality.as_deref()))
        })
    });
    available
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use async_trait::async_trait;

    use super::*;
    use crate::error::ProviderError;
    use crate::models::{
        AccountProfile, AuthPayload, ExternalArtist, ExternalTrack, UserLibrarySnapshot,
    };
    use crate::providers::MusicProvider;

    struct PlaybackStubProvider {
        id: ProviderId,
        fail_stream: bool,
        stream_calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl MusicProvider for PlaybackStubProvider {
        fn id(&self) -> ProviderId {
            self.id
        }

        async fn authenticate(
            &self,
            _payload: AuthPayload,
        ) -> Result<AccountProfile, ProviderError> {
            Ok(AccountProfile {
                external_user_id: "u".to_owned(),
                display_name: None,
            })
        }

        async fn refresh_session(&self) -> Result<(), ProviderError> {
            Ok(())
        }

        async fn search_tracks(
            &self,
            _query: &str,
            _limit: u32,
        ) -> Result<Vec<ExternalTrack>, ProviderError> {
            Ok(Vec::new())
        }

        async fn search_artists(
            &self,
            _query: &str,
            _limit: u32,
        ) -> Result<Vec<ExternalArtist>, ProviderError> {
            Ok(Vec::new())
        }

        async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError> {
            self.stream_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_stream {
                return Err(ProviderError::StreamUnavailable {
                    provider: self.id,
                    reason: "geo-blocked".to_owned(),
                });
            }
            Ok(StreamPayload::DirectUrl {
                url: format!("https://cdn.example.com/{external_id}.mp3"),
                format: "mp3".to_owned(),
                bitrate_kbps: 320,
                headers: HashMap::new(),
            })
        }

        async fn set_track_like(
            &self,
            _external_id: &str,
            _liked: bool,
        ) -> Result<(), ProviderError> {
            Ok(())
        }

        async fn set_artist_like(
            &self,
            _external_id: &str,
            _liked: bool,
        ) -> Result<(), ProviderError> {
            Ok(())
        }

        async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
            Ok(UserLibrarySnapshot::default())
        }
    }

    fn make_multi_source_track(id: &str, title: &str) -> CanonicalTrack {
        CanonicalTrack {
            id: id.to_owned(),
            isrc: None,
            title: title.to_owned(),
            artist_names: "Muse".to_owned(),
            duration_ms: 240_000,
            cover_url: None,
            is_liked: false,
            sources: vec![
                TrackSourceInfo {
                    provider: ProviderId::Vk,
                    external_id: "vk-1".to_owned(),
                    stream_quality: Some("mp3_320".to_owned()),
                    is_available: true,
                },
                TrackSourceInfo {
                    provider: ProviderId::Yandex,
                    external_id: "ym-1".to_owned(),
                    stream_quality: Some("flac".to_owned()),
                    is_available: true,
                },
            ],
        }
    }

    #[tokio::test]
    async fn automatic_fallback_switches_when_primary_provider_fails() {
        let vk_calls = Arc::new(AtomicUsize::new(0));
        let ym_calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(PlaybackStubProvider {
            id: ProviderId::Vk,
            fail_stream: true,
            stream_calls: Arc::clone(&vk_calls),
        }));
        registry.register(Arc::new(PlaybackStubProvider {
            id: ProviderId::Yandex,
            fail_stream: false,
            stream_calls: Arc::clone(&ym_calls),
        }));

        let sink = NullAudioSink;
        let mut controller = PlayerController::new();
        let state = controller
            .play_tracks(
                &sink,
                &registry,
                vec![make_multi_source_track("t-1", "Starlight")],
                0,
                Some(ProviderId::Vk),
            )
            .await
            .expect("fallback playback succeeds");

        assert_eq!(state.status, PlaybackStatus::Playing);
        assert_eq!(state.active_provider, Some(ProviderId::Yandex));
        let notice = state.fallback_notice.expect("fallback notice");
        assert!(notice.contains("VK"));
        assert!(notice.contains("YM"));
        assert_eq!(vk_calls.load(Ordering::SeqCst), 1);
        assert_eq!(ym_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn prebuffering_caches_next_track_within_10_seconds_and_advances() {
        let ym_calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(PlaybackStubProvider {
            id: ProviderId::Yandex,
            fail_stream: false,
            stream_calls: Arc::clone(&ym_calls),
        }));

        let sink = NullAudioSink;
        let mut controller = PlayerController::new();
        let t1 = CanonicalTrack {
            id: "t-1".to_owned(),
            isrc: None,
            title: "Track 1".to_owned(),
            artist_names: "Muse".to_owned(),
            duration_ms: 200_000,
            cover_url: None,
            is_liked: false,
            sources: vec![TrackSourceInfo {
                provider: ProviderId::Yandex,
                external_id: "ym-1".to_owned(),
                stream_quality: Some("flac".to_owned()),
                is_available: true,
            }],
        };
        let t2 = CanonicalTrack {
            id: "t-2".to_owned(),
            title: "Track 2".to_owned(),
            sources: vec![TrackSourceInfo {
                provider: ProviderId::Yandex,
                external_id: "ym-2".to_owned(),
                stream_quality: Some("flac".to_owned()),
                is_available: true,
            }],
            ..t1.clone()
        };

        let s1 = controller
            .play_tracks(&sink, &registry, vec![t1, t2], 0, None)
            .await
            .expect("play track 1");
        assert_eq!(s1.current_index, Some(0));
        assert_eq!(ym_calls.load(Ordering::SeqCst), 1);

        // At 150s (50s remaining), should_prebuffer must be false.
        assert!(!controller.update_position(150_000));
        // At 192s (8s remaining <= 10s), should_prebuffer returns true.
        assert!(controller.update_position(192_000));
        assert!(controller.prebuffer_next(&registry).await);
        assert_eq!(ym_calls.load(Ordering::SeqCst), 2);

        // Advancing to track 2 uses prebuffered payload (no 3rd get_stream call).
        let s2 = controller.next(&sink, &registry).await.expect("next track");
        assert_eq!(s2.current_index, Some(1));
        assert_eq!(ym_calls.load(Ordering::SeqCst), 2);

        let paused = controller.toggle_pause(&sink).await.expect("pause");
        assert_eq!(paused.status, PlaybackStatus::Paused);
        let resumed = controller.toggle_pause(&sink).await.expect("resume");
        assert_eq!(resumed.status, PlaybackStatus::Playing);
        let seeked = controller.seek(&sink, 1_500).await.expect("seek");
        assert_eq!(seeked.position_ms, 1_500);
        let prev = controller.previous(&sink, &registry).await.expect("prev");
        assert_eq!(prev.current_index, Some(0));
    }
}
