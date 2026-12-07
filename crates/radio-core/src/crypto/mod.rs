//! Secret storage abstraction for OAuth tokens and session credentials.
//!
//! `radio-core` only defines the platform-agnostic [`SecretStore`] trait and
//! an [`InMemorySecretStore`] suitable for unit tests. Production OS keyring /
//! Android Keystore implementations are injected from `src-tauri`.

use async_trait::async_trait;
use std::collections::HashMap;
use tokio::sync::RwLock;

use crate::error::StorageError;
use crate::models::ProviderId;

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
