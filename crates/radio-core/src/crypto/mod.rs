//! Secret storage abstraction for OAuth tokens and session credentials.
//!
//! `radio-core` only defines the platform-agnostic [`SecretStore`] trait,
//! redacted credential envelopes, and an [`InMemorySecretStore`] suitable for
//! unit tests. Production OS keyring / Android Keystore implementations are
//! injected from `src-tauri`.

use std::collections::HashMap;
use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::error::StorageError;
use crate::models::ProviderId;

/// Key under which serialized provider credentials are stored in [`SecretStore`].
pub const CREDENTIALS_SECRET_KEY: &str = "credentials";

/// Serialized provider credentials stored exclusively inside [`SecretStore`].
///
/// Implements a redacted [`fmt::Debug`] so tokens and cookies never appear in logs.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredCredentials {
    /// Primary OAuth access token or music user token.
    pub access_token: Option<String>,
    /// Optional OAuth refresh token or secondary developer token.
    pub refresh_token: Option<String>,
    /// Optional provider-specific user ID (e.g., Yandex UID or SoundCloud user ID).
    pub external_user_id: Option<String>,
    /// Optional client ID or secondary identifier (non-secret or dynamic client id).
    pub client_id: Option<String>,
    /// Optional session headers / cookies map.
    pub headers: HashMap<String, String>,
}

impl fmt::Debug for StoredCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredentials")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("external_user_id", &self.external_user_id)
            .field("has_client_id", &self.client_id.is_some())
            .field("header_count", &self.headers.len())
            .finish()
    }
}

/// Secure credential store interface for provider tokens and cookies.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Retrieves a secret value for the given provider and secret key.
    async fn get_secret(
        &self,
        provider: ProviderId,
        key: &str,
    ) -> Result<Option<String>, StorageError>;

    /// Stores or overwrites a secret value for the given provider and secret key.
    async fn set_secret(
        &self,
        provider: ProviderId,
        key: &str,
        value: &str,
    ) -> Result<(), StorageError>;

    /// Removes a secret value if present.
    async fn delete_secret(&self, provider: ProviderId, key: &str) -> Result<(), StorageError>;
}

/// Persists redacted provider credentials in [`SecretStore`].
pub async fn save_credentials(
    store: &dyn SecretStore,
    provider: ProviderId,
    creds: &StoredCredentials,
) -> Result<(), StorageError> {
    let serialized = serde_json::to_string(creds)
        .map_err(|err| StorageError::SecretStore(format!("failed to encode credentials: {err}")))?;
    store
        .set_secret(provider, CREDENTIALS_SECRET_KEY, &serialized)
        .await
}

/// Loads provider credentials from [`SecretStore`].
pub async fn load_credentials(
    store: &dyn SecretStore,
    provider: ProviderId,
) -> Result<Option<StoredCredentials>, StorageError> {
    let Some(raw) = store.get_secret(provider, CREDENTIALS_SECRET_KEY).await? else {
        return Ok(None);
    };
    let parsed: StoredCredentials = serde_json::from_str(&raw)
        .map_err(|err| StorageError::SecretStore(format!("failed to decode credentials: {err}")))?;
    Ok(Some(parsed))
}

/// Removes stored credentials for a provider from [`SecretStore`].
pub async fn clear_credentials(
    store: &dyn SecretStore,
    provider: ProviderId,
) -> Result<(), StorageError> {
    store.delete_secret(provider, CREDENTIALS_SECRET_KEY).await
}

/// Ephemeral in-memory [`SecretStore`] implementation for tests and local sandboxes.
#[derive(Debug, Default)]
pub struct InMemorySecretStore {
    entries: RwLock<HashMap<(ProviderId, String), String>>,
}

impl InMemorySecretStore {
    /// Creates an empty in-memory secret store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl SecretStore for InMemorySecretStore {
    async fn get_secret(
        &self,
        provider: ProviderId,
        key: &str,
    ) -> Result<Option<String>, StorageError> {
        let guard = self.entries.read().await;
        Ok(guard.get(&(provider, key.to_owned())).cloned())
    }

    async fn set_secret(
        &self,
        provider: ProviderId,
        key: &str,
        value: &str,
    ) -> Result<(), StorageError> {
        let mut guard = self.entries.write().await;
        guard.insert((provider, key.to_owned()), value.to_owned());
        Ok(())
    }

    async fn delete_secret(&self, provider: ProviderId, key: &str) -> Result<(), StorageError> {
        let mut guard = self.entries.write().await;
        guard.remove(&(provider, key.to_owned()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn credentials_round_trip_and_debug_redaction() {
        let store = InMemorySecretStore::new();
        let creds = StoredCredentials {
            access_token: Some("secret-access-token-xyz".to_owned()),
            refresh_token: Some("secret-refresh-token-abc".to_owned()),
            external_user_id: Some("user-42".to_owned()),
            client_id: Some("client-1".to_owned()),
            headers: HashMap::from([("Cookie".to_owned(), "SID=secret".to_owned())]),
        };

        let debug_text = format!("{creds:?}");
        assert!(!debug_text.contains("secret-access-token-xyz"));
        assert!(!debug_text.contains("secret-refresh-token-abc"));
        assert!(!debug_text.contains("SID=secret"));
        assert!(debug_text.contains("[REDACTED]"));

        save_credentials(&store, ProviderId::Spotify, &creds)
            .await
            .expect("save creds");

        let loaded = load_credentials(&store, ProviderId::Spotify)
            .await
            .expect("load creds")
            .expect("creds exist");
        assert_eq!(loaded, creds);

        clear_credentials(&store, ProviderId::Spotify)
            .await
            .expect("clear creds");
        let after = load_credentials(&store, ProviderId::Spotify)
            .await
            .expect("load after clear");
        assert!(after.is_none());
    }
}
