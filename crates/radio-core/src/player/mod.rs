//! Unified playback queue, audio sink abstraction, and source fallback.
//!
//! Full `symphonia` + `rodio` decoding and WebView DRM bridging are implemented in Stage 6.

use async_trait::async_trait;

use crate::error::PlayerError;
use crate::models::{PlayerStateDto, StreamPayload};

/// Platform-agnostic audio output abstraction injected into `radio-core`.
#[async_trait]
pub trait AudioSink: Send + Sync {
    /// Starts playback of a resolved direct stream payload.
    async fn play_direct(&self, payload: &StreamPayload) -> Result<(), PlayerError>;

    /// Pauses current playback.
    async fn pause(&self) -> Result<(), PlayerError>;

    /// Resumes paused playback.
    async fn resume(&self) -> Result<(), PlayerError>;

    /// Seeks to the requested position in milliseconds.
    async fn seek(&self, position_ms: u64) -> Result<(), PlayerError>;

    /// Sets normalized volume (`0.0..=1.0`).
    async fn set_volume(&self, volume: f32) -> Result<(), PlayerError>;
}

/// No-op [`AudioSink`] implementation for headless tests and Stage 1 initialization.
#[derive(Debug, Default)]
pub struct NullAudioSink;

#[async_trait]
impl AudioSink for NullAudioSink {
    async fn play_direct(&self, _payload: &StreamPayload) -> Result<(), PlayerError> {
        Ok(())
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

/// Holds the current unified playback queue snapshot.
#[derive(Debug, Default, Clone)]
pub struct PlayerController {
    state: PlayerStateDto,
}

impl PlayerController {
    /// Creates a stopped player controller with default volume.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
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
}
