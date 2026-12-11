//! Secret storage abstraction and AEAD encryption for credentials and PII.
//!
//! `radio-core` only defines the platform-agnostic [`SecretStore`] trait,
//! ChaCha20-Poly1305 encryption backed by a Keyring-stored master key, and an
//! [`InMemorySecretStore`] suitable for unit tests. Production OS keyring /
//! Android Keystore implementations are injected from `src-tauri`.

use std::collections::HashMap;
use std::fmt;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::error::StorageError;
use crate::models::ProviderId;

/// Key under which serialized provider credentials are stored in [`SecretStore`].
pub const CREDENTIALS_SECRET_KEY: &str = "credentials";

const APP_MASTER_KEY_SLOT: &str = "app_master_key";
const ENC_PREFIX: &str = "enc:v1:";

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
    /// Optional client ID or secondary identifier.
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
            .field("has_external_user_id", &self.external_user_id.is_some())
            .field("has_client_id", &self.client_id.is_some())
            .field("header_count", &self.headers.len())
            .finish()
    }
}

/// Secure credential store interface for provider tokens, cookies, and master keys.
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

    /// Retrieves an application-wide secret (such as the master PII encryption key).
    async fn get_app_secret(&self, key: &str) -> Result<Option<String>, StorageError>;

    /// Stores or overwrites an application-wide secret.
    async fn set_app_secret(&self, key: &str, value: &str) -> Result<(), StorageError>;
}

/// Authenticated ChaCha20-Poly1305 cipher keyed from [`SecretStore`].
///
/// Used so personal data in SQLite (e.g., `accounts.display_name`) and
/// serialized credentials are never stored in plaintext at rest.
#[derive(Clone)]
pub struct MasterCipher {
    key_bytes: [u8; 32],
}

impl fmt::Debug for MasterCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MasterCipher")
            .field("key_bytes", &"[REDACTED]")
            .finish()
    }
}

impl MasterCipher {
    /// Loads the 256-bit master key from [`SecretStore`] or generates and stores one.
    pub async fn load_or_init(store: &dyn SecretStore) -> Result<Self, StorageError> {
        static INIT_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
        let _guard = INIT_LOCK
            .get_or_init(|| tokio::sync::Mutex::new(()))
            .lock()
            .await;

        if let Some(encoded) = store.get_app_secret(APP_MASTER_KEY_SLOT).await? {
            let decoded = B64.decode(encoded.trim()).map_err(|err| {
                StorageError::SecretStore(format!("invalid master key encoding: {err}"))
            })?;
            let key_bytes: [u8; 32] = decoded
                .try_into()
                .map_err(|_| StorageError::SecretStore("master key must be 32 bytes".to_owned()))?;
            return Ok(Self { key_bytes });
        }

        let mut key_bytes = [0u8; 32];
        getrandom::getrandom(&mut key_bytes).map_err(|err| {
            StorageError::SecretStore(format!("failed to generate random master key: {err}"))
        })?;
        let encoded = B64.encode(key_bytes);
        store.set_app_secret(APP_MASTER_KEY_SLOT, &encoded).await?;
        Ok(Self { key_bytes })
    }

    /// Encrypts plaintext using a fresh random 96-bit nonce and returns `"enc:v1:<nonce>:<ct>"`.
    pub fn encrypt_str(&self, plaintext: &str) -> Result<String, StorageError> {
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key_bytes));
        let mut nonce_bytes = [0u8; 12];
        getrandom::getrandom(&mut nonce_bytes)
            .map_err(|err| StorageError::SecretStore(format!("failed to generate nonce: {err}")))?;
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|err| StorageError::SecretStore(format!("encryption failed: {err}")))?;

        Ok(format!(
            "{ENC_PREFIX}{}:{}",
            B64.encode(nonce_bytes),
            B64.encode(ciphertext)
        ))
    }

    /// Decrypts a `"enc:v1:<nonce>:<ct>"` string back into plaintext.
    pub fn decrypt_str(&self, value: &str) -> Result<String, StorageError> {
        let Some(rest) = value.strip_prefix(ENC_PREFIX) else {
            return Ok(value.to_owned());
        };
        let (nonce_b64, ct_b64) = rest.split_once(':').ok_or_else(|| {
            StorageError::SecretStore("malformed encrypted payload format".to_owned())
        })?;

        let nonce_vec = B64
            .decode(nonce_b64)
            .map_err(|err| StorageError::SecretStore(format!("invalid nonce base64: {err}")))?;
        let nonce_arr: [u8; 12] = nonce_vec
            .try_into()
            .map_err(|_| StorageError::SecretStore("nonce must be 12 bytes".to_owned()))?;
        let ct = B64.decode(ct_b64).map_err(|err| {
            StorageError::SecretStore(format!("invalid ciphertext base64: {err}"))
        })?;

        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key_bytes));
        let plaintext = cipher
            .decrypt(Nonce::from_slice(&nonce_arr), ct.as_ref())
            .map_err(|err| StorageError::SecretStore(format!("decryption failed: {err}")))?;

        String::from_utf8(plaintext).map_err(|err| {
            StorageError::SecretStore(format!("decrypted text is not valid UTF-8: {err}"))
        })
    }
}

/// Encrypts and persists provider credentials inside [`SecretStore`].
pub async fn save_credentials(
    store: &dyn SecretStore,
    provider: ProviderId,
    creds: &StoredCredentials,
) -> Result<(), StorageError> {
    let serialized = serde_json::to_string(creds)
        .map_err(|err| StorageError::SecretStore(format!("failed to encode credentials: {err}")))?;
    let cipher = MasterCipher::load_or_init(store).await?;
    let encrypted = cipher.encrypt_str(&serialized)?;
    store
        .set_secret(provider, CREDENTIALS_SECRET_KEY, &encrypted)
        .await
}

/// Loads and decrypts provider credentials from [`SecretStore`].
pub async fn load_credentials(
    store: &dyn SecretStore,
    provider: ProviderId,
) -> Result<Option<StoredCredentials>, StorageError> {
    let Some(raw) = store.get_secret(provider, CREDENTIALS_SECRET_KEY).await? else {
        return Ok(None);
    };
    let cipher = MasterCipher::load_or_init(store).await?;
    let json_text = cipher.decrypt_str(&raw)?;
    let parsed: StoredCredentials = serde_json::from_str(&json_text)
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
#[derive(Default)]
pub struct InMemorySecretStore {
    entries: RwLock<HashMap<(ProviderId, String), String>>,
    app_entries: RwLock<HashMap<String, String>>,
}

impl fmt::Debug for InMemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemorySecretStore")
            .field("entries", &"[REDACTED]")
            .field("app_entries", &"[REDACTED]")
            .finish()
    }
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

    async fn get_app_secret(&self, key: &str) -> Result<Option<String>, StorageError> {
        let guard = self.app_entries.read().await;
        Ok(guard.get(key).cloned())
    }

    async fn set_app_secret(&self, key: &str, value: &str) -> Result<(), StorageError> {
        let mut guard = self.app_entries.write().await;
        guard.insert(key.to_owned(), value.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn credentials_round_trip_encryption_and_debug_redaction() {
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
        assert!(!debug_text.contains("user-42"));
        assert!(debug_text.contains("[REDACTED]"));

        save_credentials(&store, ProviderId::Spotify, &creds)
            .await
            .expect("save creds");

        // Stored payload inside SecretStore must be AEAD-encrypted, never plaintext JSON.
        let raw_stored = store
            .get_secret(ProviderId::Spotify, CREDENTIALS_SECRET_KEY)
            .await
            .expect("raw get")
            .expect("raw exists");
        assert!(raw_stored.starts_with(ENC_PREFIX));
        assert!(!raw_stored.contains("secret-access-token-xyz"));
        assert!(!raw_stored.contains("SID=secret"));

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

    #[tokio::test]
    async fn master_cipher_encrypts_and_decrypts_pii() {
        let store = InMemorySecretStore::new();
        let cipher = MasterCipher::load_or_init(&store)
            .await
            .expect("init cipher");
        let encrypted = cipher
            .encrypt_str("Иван Космонавтов")
            .expect("encrypt display name");
        assert!(encrypted.starts_with(ENC_PREFIX));
        assert!(!encrypted.contains("Иван"));

        let decrypted = cipher
            .decrypt_str(&encrypted)
            .expect("decrypt display name");
        assert_eq!(decrypted, "Иван Космонавтов");
    }
}
