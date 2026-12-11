//! Platform-specific [`SecretStore`] implementations for `src-tauri`.
//!
//! On Desktop, uses OS Keyring (`Windows Credential Manager`, `macOS Keychain`,
//! or `Linux Secret Service`) and falls back automatically to an AEAD-encrypted
//! (`ChaCha20-Poly1305`, `0600`) local vault file when a Linux desktop session
//! has no `org.freedesktop.secrets` D-Bus service running.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use radio_core::crypto::SecretStore;
use radio_core::error::StorageError;
use radio_core::models::ProviderId;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

const VAULT_FILE_NAME: &str = "secrets.vault.enc";
const SALT_FILE_NAME: &str = "vault.salt";

/// AEAD-encrypted file-backed secret store used on Android and as a headless/WM
/// Linux fallback when `org.freedesktop.secrets` is absent.
pub struct EncryptedVaultStore {
    vault_path: PathBuf,
    salt_path: PathBuf,
    lock: Mutex<()>,
}

impl EncryptedVaultStore {
    #[must_use]
    pub fn new(app_data_dir: &Path) -> Self {
        Self {
            vault_path: app_data_dir.join(VAULT_FILE_NAME),
            salt_path: app_data_dir.join(SALT_FILE_NAME),
            lock: Mutex::new(()),
        }
    }

    fn slot_key(provider: ProviderId, key: &str) -> String {
        format!("{}:{key}", provider.as_str())
    }

    fn app_slot_key(key: &str) -> String {
        format!("app:{key}")
    }

    fn derive_key_blocking(salt_path: &Path, vault_path: &Path) -> Result<[u8; 32], StorageError> {
        let salt = if salt_path.exists() {
            std::fs::read(salt_path)
                .map_err(|e| StorageError::SecretStore(format!("read vault salt failed: {e}")))?
        } else {
            let mut buf = [0u8; 32];
            getrandom::getrandom(&mut buf)
                .map_err(|e| StorageError::SecretStore(format!("salt rng failed: {e}")))?;
            write_private_file(salt_path, &buf)?;
            buf.to_vec()
        };

        let mut hasher = Sha256::new();
        hasher.update(b"intergalactic-radio-vault-v1:");
        hasher.update(&salt);
        hasher.update(vault_path.to_string_lossy().as_bytes());
        if let Ok(machine_id) = std::fs::read("/etc/machine-id") {
            hasher.update(&machine_id);
        }
        let digest = hasher.finalize();
        let mut key = [0u8; 32];
        key.copy_from_slice(&digest);
        Ok(key)
    }

    fn read_map_blocking(
        vault_path: &Path,
        salt_path: &Path,
    ) -> Result<HashMap<String, String>, StorageError> {
        if !vault_path.exists() {
            return Ok(HashMap::new());
        }
        let encoded = std::fs::read_to_string(vault_path)
            .map_err(|e| StorageError::SecretStore(format!("read vault failed: {e}")))?;
        let trimmed = encoded.trim();
        if trimmed.is_empty() {
            return Ok(HashMap::new());
        }

        let (nonce_b64, ct_b64) = trimmed
            .split_once(':')
            .ok_or_else(|| StorageError::SecretStore("malformed encrypted vault".to_owned()))?;
        let nonce_vec = B64
            .decode(nonce_b64)
            .map_err(|e| StorageError::SecretStore(format!("vault nonce decode: {e}")))?;
        let nonce_arr: [u8; 12] = nonce_vec
            .try_into()
            .map_err(|_| StorageError::SecretStore("invalid vault nonce length".to_owned()))?;
        let ct = B64
            .decode(ct_b64)
            .map_err(|e| StorageError::SecretStore(format!("vault payload decode: {e}")))?;

        let key = Self::derive_key_blocking(salt_path, vault_path)?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
        let plaintext = cipher
            .decrypt(Nonce::from_slice(&nonce_arr), ct.as_ref())
            .map_err(|e| StorageError::SecretStore(format!("vault decrypt failed: {e}")))?;

        serde_json::from_slice(&plaintext)
            .map_err(|e| StorageError::SecretStore(format!("vault json decode failed: {e}")))
    }

    fn write_map_blocking(
        vault_path: &Path,
        salt_path: &Path,
        map: &HashMap<String, String>,
    ) -> Result<(), StorageError> {
        let key = Self::derive_key_blocking(salt_path, vault_path)?;
        let json_bytes = serde_json::to_vec(map)
            .map_err(|e| StorageError::SecretStore(format!("vault json encode failed: {e}")))?;

        let mut nonce_bytes = [0u8; 12];
        getrandom::getrandom(&mut nonce_bytes)
            .map_err(|e| StorageError::SecretStore(format!("vault nonce rng failed: {e}")))?;

        let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), json_bytes.as_ref())
            .map_err(|e| StorageError::SecretStore(format!("vault encrypt failed: {e}")))?;

        let encoded = format!("{}:{}", B64.encode(nonce_bytes), B64.encode(ct));
        write_private_file(vault_path, encoded.as_bytes())
    }

    async fn get_slot(&self, slot: String) -> Result<Option<String>, StorageError> {
        let _guard = self.lock.lock().await;
        let vault_path = self.vault_path.clone();
        let salt_path = self.salt_path.clone();
        tokio::task::spawn_blocking(move || {
            let map = Self::read_map_blocking(&vault_path, &salt_path)?;
            Ok(map.get(&slot).cloned())
        })
        .await
        .map_err(|e| StorageError::SecretStore(format!("vault task join failed: {e}")))?
    }

    async fn set_slot(&self, slot: String, value: String) -> Result<(), StorageError> {
        let _guard = self.lock.lock().await;
        let vault_path = self.vault_path.clone();
        let salt_path = self.salt_path.clone();
        tokio::task::spawn_blocking(move || {
            let mut map = Self::read_map_blocking(&vault_path, &salt_path)?;
            map.insert(slot, value);
            Self::write_map_blocking(&vault_path, &salt_path, &map)
        })
        .await
        .map_err(|e| StorageError::SecretStore(format!("vault task join failed: {e}")))?
    }

    async fn delete_slot(&self, slot: String) -> Result<(), StorageError> {
        let _guard = self.lock.lock().await;
        let vault_path = self.vault_path.clone();
        let salt_path = self.salt_path.clone();
        tokio::task::spawn_blocking(move || {
            let mut map = Self::read_map_blocking(&vault_path, &salt_path)?;
            if map.remove(&slot).is_some() {
                Self::write_map_blocking(&vault_path, &salt_path, &map)?;
            }
            Ok(())
        })
        .await
        .map_err(|e| StorageError::SecretStore(format!("vault task join failed: {e}")))?
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| StorageError::SecretStore(format!("create vault dir failed: {e}")))?;
    }
    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("vault"),
        uuid::Uuid::new_v4().simple()
    );
    let tmp_path = path.with_file_name(tmp_name);

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|e| StorageError::SecretStore(format!("create temp vault failed: {e}")))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp_path);
                StorageError::SecretStore(format!("write temp vault failed: {e}"))
            })?;
    }

    #[cfg(not(unix))]
    {
        std::fs::write(&tmp_path, bytes).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            StorageError::SecretStore(format!("write temp vault failed: {e}"))
        })?;
    }

    std::fs::rename(&tmp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        StorageError::SecretStore(format!("atomic vault rename failed: {e}"))
    })?;
    Ok(())
}

#[async_trait]
impl SecretStore for EncryptedVaultStore {
    async fn get_secret(
        &self,
        provider: ProviderId,
        key: &str,
    ) -> Result<Option<String>, StorageError> {
        self.get_slot(Self::slot_key(provider, key)).await
    }

    async fn set_secret(
        &self,
        provider: ProviderId,
        key: &str,
        value: &str,
    ) -> Result<(), StorageError> {
        self.set_slot(Self::slot_key(provider, key), value.to_owned())
            .await
    }

    async fn delete_secret(&self, provider: ProviderId, key: &str) -> Result<(), StorageError> {
        self.delete_slot(Self::slot_key(provider, key)).await
    }

    async fn get_app_secret(&self, key: &str) -> Result<Option<String>, StorageError> {
        self.get_slot(Self::app_slot_key(key)).await
    }

    async fn set_app_secret(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.set_slot(Self::app_slot_key(key), value.to_owned())
            .await
    }
}

#[cfg(not(target_os = "android"))]
mod desktop {
    use std::path::Path;

    use async_trait::async_trait;
    use keyring::{Entry, Error as KeyringError};
    use radio_core::crypto::SecretStore;
    use radio_core::error::StorageError;
    use radio_core::models::ProviderId;
    use tracing::warn;

    use super::EncryptedVaultStore;

    const SERVICE_NAME: &str = "org.intergalactic.radio";

    /// Desktop credential store backed by OS Keyring with automatic encrypted
    /// local vault fallback when Secret Service D-Bus daemon is unavailable.
    pub struct KeyringSecretStore {
        fallback: EncryptedVaultStore,
    }

    impl KeyringSecretStore {
        #[must_use]
        pub fn new(app_data_dir: &Path) -> Self {
            Self {
                fallback: EncryptedVaultStore::new(app_data_dir),
            }
        }

        async fn keyring_get(account: String) -> Result<Option<String>, KeyringError> {
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(SERVICE_NAME, &account)?;
                match entry.get_password() {
                    Ok(v) => Ok(Some(v)),
                    Err(KeyringError::NoEntry) => Ok(None),
                    Err(e) => Err(e),
                }
            })
            .await
            .map_err(|e| KeyringError::PlatformFailure(Box::new(e)))?
        }

        async fn keyring_set(account: String, value: String) -> Result<(), KeyringError> {
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(SERVICE_NAME, &account)?;
                entry.set_password(&value)
            })
            .await
            .map_err(|e| KeyringError::PlatformFailure(Box::new(e)))?
        }

        async fn keyring_delete(account: String) -> Result<(), KeyringError> {
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(SERVICE_NAME, &account)?;
                match entry.delete_credential() {
                    Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
                    Err(e) => Err(e),
                }
            })
            .await
            .map_err(|e| KeyringError::PlatformFailure(Box::new(e)))?
        }
    }

    #[async_trait]
    impl SecretStore for KeyringSecretStore {
        async fn get_secret(
            &self,
            provider: ProviderId,
            key: &str,
        ) -> Result<Option<String>, StorageError> {
            let account = EncryptedVaultStore::slot_key(provider, key);
            match Self::keyring_get(account).await {
                Ok(Some(v)) => Ok(Some(v)),
                Ok(None) | Err(_) => self.fallback.get_secret(provider, key).await,
            }
        }

        async fn set_secret(
            &self,
            provider: ProviderId,
            key: &str,
            value: &str,
        ) -> Result<(), StorageError> {
            let account = EncryptedVaultStore::slot_key(provider, key);
            match Self::keyring_set(account, value.to_owned()).await {
                Ok(()) => {
                    let _ = self.fallback.delete_secret(provider, key).await;
                    Ok(())
                }
                Err(err) => {
                    warn!(error = %err, "OS keyring unavailable; using encrypted vault fallback");
                    self.fallback.set_secret(provider, key, value).await
                }
            }
        }

        async fn delete_secret(&self, provider: ProviderId, key: &str) -> Result<(), StorageError> {
            let account = EncryptedVaultStore::slot_key(provider, key);
            if let Err(err) = Self::keyring_delete(account).await {
                warn!(error = %err, "OS keyring delete failed; removing vault fallback entry");
            }
            self.fallback.delete_secret(provider, key).await
        }

        async fn get_app_secret(&self, key: &str) -> Result<Option<String>, StorageError> {
            let account = EncryptedVaultStore::app_slot_key(key);
            match Self::keyring_get(account).await {
                Ok(Some(v)) => Ok(Some(v)),
                Ok(None) | Err(_) => self.fallback.get_app_secret(key).await,
            }
        }

        async fn set_app_secret(&self, key: &str, value: &str) -> Result<(), StorageError> {
            let account = EncryptedVaultStore::app_slot_key(key);
            match Self::keyring_set(account, value.to_owned()).await {
                Ok(()) => {
                    let _ = self
                        .fallback
                        .delete_slot(EncryptedVaultStore::app_slot_key(key))
                        .await;
                    Ok(())
                }
                Err(err) => {
                    warn!(error = %err, "OS keyring unavailable; using encrypted vault fallback");
                    self.fallback.set_app_secret(key, value).await
                }
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
pub use desktop::KeyringSecretStore as PlatformSecretStore;

#[cfg(target_os = "android")]
pub use EncryptedVaultStore as PlatformSecretStore;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn encrypted_vault_never_stores_plaintext_on_disk() {
        let dir = std::env::temp_dir().join(format!("ir_vault_test_{}", uuid::Uuid::new_v4()));
        let store = EncryptedVaultStore::new(&dir);

        store
            .set_secret(
                ProviderId::Yandex,
                "credentials",
                "super-secret-oauth-token",
            )
            .await
            .expect("write secret");

        let raw_file = std::fs::read_to_string(dir.join(VAULT_FILE_NAME)).expect("read raw vault");
        assert!(!raw_file.contains("super-secret-oauth-token"));

        let loaded = store
            .get_secret(ProviderId::Yandex, "credentials")
            .await
            .expect("read secret")
            .expect("secret exists");
        assert_eq!(loaded, "super-secret-oauth-token");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
