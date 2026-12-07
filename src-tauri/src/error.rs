use radio_core::error::{CoreError, PlayerError, ProviderError, StorageError};
use radio_core::models::ProviderId;
use serde::Serialize;

/// IPC error payload returned by Tauri commands.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    pub code: String,
    pub message: String,
    pub provider: Option<ProviderId>,
}

impl AppError {
    #[must_use]
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        provider: Option<ProviderId>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            provider,
        }
    }
}

impl From<StorageError> for AppError {
    fn from(err: StorageError) -> Self {
        match &err {
            StorageError::NotFound { .. } => Self::new("NOT_FOUND", err.to_string(), None),
            StorageError::InvalidData(_) => Self::new("INVALID_DATA", err.to_string(), None),
            StorageError::SecretStore(_) => Self::new("SECRET_STORE_ERROR", err.to_string(), None),
            StorageError::Database(_) | StorageError::Migration(_) => {
                Self::new("DB_ERROR", err.to_string(), None)
            }
        }
    }
}

impl From<ProviderError> for AppError {
    fn from(err: ProviderError) -> Self {
        match &err {
            ProviderError::AuthExpired { provider } => {
                Self::new("AUTH_EXPIRED", err.to_string(), Some(*provider))
            }
            ProviderError::RateLimited { provider, .. } => {
                Self::new("RATE_LIMITED", err.to_string(), Some(*provider))
            }
            ProviderError::StreamUnavailable { provider, .. } => {
                Self::new("STREAM_UNAVAILABLE", err.to_string(), Some(*provider))
            }
            ProviderError::InvalidResponse { provider, .. } => {
                Self::new("INVALID_RESPONSE", err.to_string(), Some(*provider))
            }
            ProviderError::NotImplemented { provider, .. } => {
                Self::new("NOT_IMPLEMENTED", err.to_string(), Some(*provider))
            }
            ProviderError::Network(_) => Self::new("NETWORK_ERROR", err.to_string(), None),
        }
    }
}

impl From<PlayerError> for AppError {
    fn from(err: PlayerError) -> Self {
        Self::new("PLAYER_ERROR", err.to_string(), None)
    }
}

impl From<CoreError> for AppError {
    fn from(err: CoreError) -> Self {
        match err {
            CoreError::Provider(e) => e.into(),
            CoreError::Storage(e) => e.into(),
            CoreError::Player(e) => e.into(),
            CoreError::Matcher(e) => Self::new("MATCHER_ERROR", e.to_string(), None),
            CoreError::Sync(e) => Self::new("SYNC_ERROR", e.to_string(), None),
            CoreError::Validation(msg) => Self::new("VALIDATION_ERROR", msg, None),
        }
    }
}
