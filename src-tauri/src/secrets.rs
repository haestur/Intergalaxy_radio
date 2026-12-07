//! Platform-specific [`SecretStore`] implementations for `src-tauri`.

#[cfg(not(target_os = "android"))]
mod desktop {
    use async_trait::async_trait;
    use keyring::{Entry, Error as KeyringError};
    use radio_core::crypto::SecretStore;
    use radio_core::error::StorageError;
    use radio_core::models::ProviderId;

    const SERVICE_NAME: &str = "org.intergalactic.radio";

    /// Desktop credential store backed by Windows Credential Manager,
    /// Linux Secret Service, or macOS Keychain via `keyring`.
    #[derive(Debug, Default)]
    pub struct KeyringSecretStore;

    impl KeyringSecretStore {
        #[must_use]
        pub fn new() -> Self {
            Self
        }

        fn account_key(provider: ProviderId, key: &str) -> String {
            format!("{}:{key}", provider.as_str())
        }
    }

    #[async_trait]
    impl SecretStore for KeyringSecretStore {
        async fn get_secret(
            &self,
            provider: ProviderId,
            key: &str,
        ) -> Result<Option<String>, StorageError> {
            let account = Self::account_key(provider, key);
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(SERVICE_NAME, &account)
                    .map_err(|e| StorageError::SecretStore(e.to_string()))?;
                match entry.get_password() {
                    Ok(value) => Ok(Some(value)),
                    Err(KeyringError::NoEntry) => Ok(None),
                    Err(err) => Err(StorageError::SecretStore(err.to_string())),
                }
            })
            .await
            .map_err(|e| StorageError::SecretStore(format!("keyring task join failed: {e}")))?
        }

        async fn set_secret(
            &self,
            provider: ProviderId,
            key: &str,
            value: &str,
        ) -> Result<(), StorageError> {
            let account = Self::account_key(provider, key);
            let value_owned = value.to_owned();
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(SERVICE_NAME, &account)
                    .map_err(|e| StorageError::SecretStore(e.to_string()))?;
                entry
                    .set_password(&value_owned)
                    .map_err(|e| StorageError::SecretStore(e.to_string()))
            })
            .await
            .map_err(|e| StorageError::SecretStore(format!("keyring task join failed: {e}")))?
        }

        async fn delete_secret(&self, provider: ProviderId, key: &str) -> Result<(), StorageError> {
            let account = Self::account_key(provider, key);
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(SERVICE_NAME, &account)
                    .map_err(|e| StorageError::SecretStore(e.to_string()))?;
                match entry.delete_credential() {
                    Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
                    Err(err) => Err(StorageError::SecretStore(err.to_string())),
                }
            })
            .await
            .map_err(|e| StorageError::SecretStore(format!("keyring task join failed: {e}")))?
        }

        async fn get_app_secret(&self, key: &str) -> Result<Option<String>, StorageError> {
            let account = format!("app:{key}");
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(SERVICE_NAME, &account)
                    .map_err(|e| StorageError::SecretStore(e.to_string()))?;
                match entry.get_password() {
                    Ok(value) => Ok(Some(value)),
                    Err(KeyringError::NoEntry) => Ok(None),
                    Err(err) => Err(StorageError::SecretStore(err.to_string())),
                }
            })
            .await
            .map_err(|e| StorageError::SecretStore(format!("keyring task join failed: {e}")))?
        }

        async fn set_app_secret(&self, key: &str, value: &str) -> Result<(), StorageError> {
            let account = format!("app:{key}");
            let value_owned = value.to_owned();
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(SERVICE_NAME, &account)
                    .map_err(|e| StorageError::SecretStore(e.to_string()))?;
                entry
                    .set_password(&value_owned)
                    .map_err(|e| StorageError::SecretStore(e.to_string()))
            })
            .await
            .map_err(|e| StorageError::SecretStore(format!("keyring task join failed: {e}")))?
        }
    }
}

#[cfg(target_os = "android")]
mod android {
    use radio_core::crypto::InMemorySecretStore;

    /// Android secret store wrapper (bridged to Android Keystore in Stage 6 native plugin).
    pub type AndroidSecretStore = InMemorySecretStore;
}

#[cfg(not(target_os = "android"))]
pub use desktop::KeyringSecretStore as PlatformSecretStore;

#[cfg(target_os = "android")]
pub use android::AndroidSecretStore as PlatformSecretStore;
