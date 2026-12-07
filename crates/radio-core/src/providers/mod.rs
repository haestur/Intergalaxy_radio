//! Streaming provider trait, registry, and isolated provider adapters.
//!
//! Each streaming service lives in its own module and must not depend on any
//! other provider module.

pub mod apple;
mod http;
pub mod soundcloud;
pub mod spotify;
pub mod vk;
pub mod yandex;
pub mod ytmusic;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use uuid::Uuid;

use crate::crypto::{clear_credentials, load_credentials, MasterCipher, SecretStore};
use crate::db::Database;
use crate::error::{CoreError, ProviderError};
use crate::models::{
    AccountDto, AccountProfile, AccountStatus, AuthPayload, ExternalArtist, ExternalTrack,
    ProviderDiagnosticReport, ProviderId, StreamPayload, UserLibrarySnapshot,
};

use self::apple::AppleMusicProvider;
use self::soundcloud::SoundCloudProvider;
use self::spotify::SpotifyProvider;
use self::vk::VkMusicProvider;
use self::yandex::YandexMusicProvider;
use self::ytmusic::YtMusicProvider;

/// Unified async interface implemented by all 6 music streaming adapters.
#[async_trait]
pub trait MusicProvider: Send + Sync {
    /// Returns the provider identifier implemented by this adapter.
    fn id(&self) -> ProviderId;

    /// Authenticates or exchanges credentials and returns the user profile.
    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError>;

    /// Refreshes an expired access token using stored credentials.
    async fn refresh_session(&self) -> Result<(), ProviderError>;

    /// Searches tracks on this provider.
    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalTrack>, ProviderError>;

    /// Searches artists on this provider.
    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<ExternalArtist>, ProviderError>;

    /// Resolves a playable stream payload for a provider-specific track ID.
    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError>;

    /// Sets or removes a remote like on a track.
    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError>;

    /// Sets or removes a remote like/follow on an artist.
    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError>;

    /// Fetches the user's liked tracks and artists snapshot for initial indexing.
    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError>;
}

/// Registry holding configured [`MusicProvider`] adapters keyed by [`ProviderId`].
#[derive(Default)]
pub struct ProviderRegistry {
    providers: HashMap<ProviderId, Arc<dyn MusicProvider>>,
}

impl ProviderRegistry {
    /// Creates an empty provider registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces a provider adapter.
    pub fn register(&mut self, provider: Arc<dyn MusicProvider>) {
        self.providers.insert(provider.id(), provider);
    }

    /// Builds a registry containing production adapters for all 6 supported providers.
    pub fn with_default_providers(secrets: Arc<dyn SecretStore>) -> Result<Self, ProviderError> {
        let mut registry = Self::new();
        registry.register(Arc::new(SpotifyProvider::new(Arc::clone(&secrets))?));
        registry.register(Arc::new(AppleMusicProvider::new(Arc::clone(&secrets))?));
        registry.register(Arc::new(YtMusicProvider::new(Arc::clone(&secrets))?));
        registry.register(Arc::new(YandexMusicProvider::new(Arc::clone(&secrets))?));
        registry.register(Arc::new(VkMusicProvider::new(Arc::clone(&secrets))?));
        registry.register(Arc::new(SoundCloudProvider::new(secrets)?));
        Ok(registry)
    }

    /// Looks up a provider adapter by its identifier.
    #[must_use]
    pub fn get(&self, id: ProviderId) -> Option<Arc<dyn MusicProvider>> {
        self.providers.get(&id).cloned()
    }
    /// Returns all registered provider IDs.
    #[must_use]
    pub fn list_ids(&self) -> Vec<ProviderId> {
        self.providers.keys().copied().collect()
    }
}

/// Authenticates a provider, persists encrypted credentials in [`SecretStore`],
/// and records the account in SQLite with AEAD-encrypted `display_name`.
pub async fn connect_provider(
    db: &Database,
    secrets: &dyn SecretStore,
    registry: &ProviderRegistry,
    provider_id: ProviderId,
    payload: AuthPayload,
) -> Result<AccountDto, CoreError> {
    let provider = registry
        .get(provider_id)
        .ok_or(ProviderError::NotImplemented {
            provider: provider_id,
            operation: "connect",
        })?;

    let profile = provider.authenticate(payload).await?;
    let cipher = MasterCipher::load_or_init(secrets).await?;
    let encrypted_name = profile
        .display_name
        .as_deref()
        .map(|name| cipher.encrypt_str(name))
        .transpose()?;

    let account_id = Uuid::new_v4().to_string();
    let mut account = db
        .upsert_account(
            &account_id,
            provider_id,
            encrypted_name.as_deref(),
            AccountStatus::Active,
            None,
        )
        .await?;

    account.display_name = profile.display_name;
    Ok(account)
}

/// Lists accounts from SQLite and decrypts `display_name` via [`MasterCipher`].
pub async fn list_accounts_decrypted(
    db: &Database,
    secrets: &dyn SecretStore,
) -> Result<Vec<AccountDto>, CoreError> {
    let mut accounts = db.list_accounts().await?;
    if accounts.is_empty() {
        return Ok(accounts);
    }

    let cipher = MasterCipher::load_or_init(secrets).await?;
    for acc in &mut accounts {
        if let Some(enc_name) = acc.display_name.as_deref() {
            acc.display_name = Some(cipher.decrypt_str(enc_name)?);
        }
    }
    Ok(accounts)
}

/// Clears stored credentials from [`SecretStore`] and removes the account from SQLite.
pub async fn disconnect_provider(
    db: &Database,
    secrets: &dyn SecretStore,
    provider_id: ProviderId,
) -> Result<(), CoreError> {
    clear_credentials(secrets, provider_id).await?;
    db.delete_account(provider_id).await?;
    Ok(())
}

/// Runs a safe, non-secret connection & live search check for a single provider.
pub async fn diagnose_provider(
    secrets: &dyn SecretStore,
    registry: &ProviderRegistry,
    provider_id: ProviderId,
) -> Result<ProviderDiagnosticReport, CoreError> {
    let creds = load_credentials(secrets, provider_id).await?;
    let has_credentials = creds.is_some();
    let has_access_token = creds
        .as_ref()
        .and_then(|c| c.access_token.as_deref())
        .is_some_and(|t| !t.trim().is_empty());
    let has_session_headers = creds.as_ref().is_some_and(|c| !c.headers.is_empty());

    if !has_credentials {
        return Ok(ProviderDiagnosticReport {
            provider: provider_id,
            has_credentials: false,
            has_access_token: false,
            has_session_headers: false,
            search_ok: false,
            sample_tracks_count: 0,
            message: "Учётные данные в SecretStore не найдены".to_owned(),
        });
    }

    let Some(adapter) = registry.get(provider_id) else {
        return Ok(ProviderDiagnosticReport {
            provider: provider_id,
            has_credentials,
            has_access_token,
            has_session_headers,
            search_ok: false,
            sample_tracks_count: 0,
            message: "Адаптер провайдера не зарегистрирован".to_owned(),
        });
    };

    match adapter.search_tracks("test", 3).await {
        Ok(tracks) => Ok(ProviderDiagnosticReport {
            provider: provider_id,
            has_credentials,
            has_access_token,
            has_session_headers,
            search_ok: true,
            sample_tracks_count: tracks.len(),
            message: format!("ОК: тестовый поиск вернул {} трек(ов)", tracks.len()),
        }),
        Err(err) => Ok(ProviderDiagnosticReport {
            provider: provider_id,
            has_credentials,
            has_access_token,
            has_session_headers,
            search_ok: false,
            sample_tracks_count: 0,
            message: err.to_string(),
        }),
    }
}
