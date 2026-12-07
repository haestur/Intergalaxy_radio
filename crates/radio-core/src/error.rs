//! Typed error definitions for `radio-core`.

use thiserror::Error;

use crate::models::ProviderId;

/// Errors originating from music streaming provider adapters.
#[derive(Debug, Error)]
pub enum ProviderError {
    /// Stored or supplied authentication credentials have expired or are invalid.
    #[error("authentication expired or invalid for {provider}")]
    AuthExpired {
        /// Provider whose session failed.
        provider: ProviderId,
    },

    /// Provider rejected requests due to rate limiting.
    #[error("rate limited by {provider}")]
    RateLimited {
        /// Provider that throttled the request.
        provider: ProviderId,
        /// Optional server-suggested delay in seconds.
        retry_after_secs: Option<u64>,
    },

    /// Requested track stream is unavailable (geo-blocked, deleted, or requires premium).
    #[error("stream unavailable on {provider}: {reason}")]
    StreamUnavailable {
        /// Provider reporting unavailability.
        provider: ProviderId,
        /// Human-readable reason.
        reason: String,
    },

    /// HTTP transport or network failure.
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),

    /// Failed to parse or validate upstream provider response.
    #[error("invalid response from {provider}: {details}")]
    InvalidResponse {
        /// Provider returning the unexpected payload.
        provider: ProviderId,
        /// Diagnostic details (without secrets).
        details: String,
    },

    /// Provider capability is not implemented yet in the current stage.
    #[error("provider {provider} operation `{operation}` is not implemented")]
    NotImplemented {
        /// Target provider.
        provider: ProviderId,
        /// Operation name.
        operation: &'static str,
    },
}

/// Errors produced by the track and artist matching engine.
#[derive(Debug, Error)]
pub enum MatcherError {
    /// Input metadata was empty or invalid.
    #[error("invalid metadata for matching: {0}")]
    InvalidInput(String),
}

/// Errors related to SQLite persistence and secret storage.
#[derive(Debug, Error)]
pub enum StorageError {
    /// Underlying SQLx database error.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    /// Database schema migration failure.
    #[error("migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    /// OS keyring or secure credential storage failure.
    #[error("secret store error: {0}")]
    SecretStore(String),

    /// Requested entity was not found.
    #[error("{entity} not found: {id}")]
    NotFound {
        /// Entity type name.
        entity: &'static str,
        /// Entity identifier.
        id: String,
    },

    /// Invalid input or serialization failure in storage operations.
    #[error("invalid storage data: {0}")]
    InvalidData(String),
}

/// Errors from the unified playback queue and audio pipeline.
#[derive(Debug, Error)]
pub enum PlayerError {
    /// Playback queue is empty or index is out of bounds.
    #[error("invalid queue state: {0}")]
    InvalidQueue(String),

    /// All configured sources for the requested track failed.
    #[error("no playable source available for track {track_id}")]
    NoPlayableSource {
        /// Canonical track ID.
        track_id: String,
    },

    /// Audio decoding or output device failure.
    #[error("audio backend error: {0}")]
    AudioBackend(String),
}

/// Errors from background synchronization workers.
#[derive(Debug, Error)]
pub enum SyncError {
    /// Persistence error during sync queue processing.
    #[error("sync storage error: {0}")]
    Storage(#[from] StorageError),

    /// Provider failure during background sync.
    #[error("sync provider error: {0}")]
    Provider(#[from] ProviderError),
}

/// Top-level error enum aggregating all `radio-core` subsystems.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Provider subsystem error.
    #[error(transparent)]
    Provider(#[from] ProviderError),

    /// Matcher subsystem error.
    #[error(transparent)]
    Matcher(#[from] MatcherError),

    /// Storage or secret store subsystem error.
    #[error(transparent)]
    Storage(#[from] StorageError),

    /// Player subsystem error.
    #[error(transparent)]
    Player(#[from] PlayerError),

    /// Sync worker subsystem error.
    #[error(transparent)]
    Sync(#[from] SyncError),

    /// Validation failure on input parameters.
    #[error("validation error: {0}")]
    Validation(String),
}
