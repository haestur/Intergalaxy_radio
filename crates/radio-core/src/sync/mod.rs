//! Library snapshot indexing and background synchronization workers.

use tracing::warn;

use crate::db::Database;
use crate::error::{CoreError, ProviderError};
use crate::models::{AccountStatus, CanonicalTrack, LibraryIndexedEvent, ProviderId};
use crate::providers::ProviderRegistry;

/// Maximum retry attempts before marking a sync task as `failed`.
pub const MAX_SYNC_RETRIES: u32 = 5;

/// Maximum concurrent requests allowed per streaming provider.
pub const MAX_CONCURRENT_PER_PROVIDER: usize = 2;

/// Returns the list of provider IDs eligible for a library sync request.
pub async fn list_sync_targets(
    db: &Database,
    target: Option<ProviderId>,
) -> Result<Vec<ProviderId>, CoreError> {
    if let Some(provider) = target {
        return Ok(vec![provider]);
    }
    let accounts = db.list_accounts().await?;
    Ok(accounts
        .into_iter()
        .filter(|acc| acc.status == AccountStatus::Active)
        .map(|acc| acc.provider)
        .collect())
}

/// Fetches a user's liked library snapshot from one provider and persists deduplicated
/// canonical tracks and artists into SQLite.
pub async fn sync_provider_library(
    db: &Database,
    registry: &ProviderRegistry,
    provider: ProviderId,
    now_unix: i64,
) -> Result<LibraryIndexedEvent, CoreError> {
    let adapter = registry
        .get(provider)
        .ok_or_else(|| ProviderError::InvalidResponse {
            provider,
            details: "provider adapter not registered".to_owned(),
        })?;

    let snapshot = match adapter.fetch_user_library().await {
        Ok(snap) => snap,
        Err(ProviderError::AuthExpired { provider: expired }) => {
            let _ = db
                .update_account_status(expired, AccountStatus::Expired)
                .await;
            return Err(CoreError::Provider(ProviderError::AuthExpired {
                provider: expired,
            }));
        }
        Err(err) => return Err(CoreError::Provider(err)),
    };

    let (tracks_indexed, artists_indexed) = db
        .upsert_external_library_snapshot(&snapshot.liked_tracks, &snapshot.liked_artists, now_unix)
        .await?;
    db.update_account_sync_time(provider, now_unix).await?;

    Ok(LibraryIndexedEvent {
        provider,
        tracks_indexed,
        artists_indexed,
    })
}

/// Updates a track's local like state and propagates the change to connected providers.
pub async fn toggle_track_like_everywhere(
    db: &Database,
    registry: &ProviderRegistry,
    track_id: &str,
    liked: bool,
) -> Result<CanonicalTrack, CoreError> {
    let track = db.toggle_track_like(track_id, liked).await?;
    for source in &track.sources {
        if !source.is_available {
            continue;
        }
        let Some(adapter) = registry.get(source.provider) else {
            continue;
        };
        if let Err(err) = adapter.set_track_like(&source.external_id, liked).await {
            warn!(
                provider = %source.provider,
                error = %err,
                "failed to propagate track like remotely"
            );
        }
    }
    Ok(track)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use async_trait::async_trait;

    use super::*;
    use crate::models::{
        AccountProfile, AuthPayload, ExternalArtist, ExternalTrack, StreamPayload,
        UserLibrarySnapshot,
    };
    use crate::providers::MusicProvider;

    struct StubSyncProvider {
        id: ProviderId,
        expire: bool,
        like_called: Arc<AtomicBool>,
    }

    #[async_trait]
    impl MusicProvider for StubSyncProvider {
        fn id(&self) -> ProviderId {
            self.id
        }

        async fn authenticate(
            &self,
            _payload: AuthPayload,
        ) -> Result<AccountProfile, ProviderError> {
            Ok(AccountProfile {
                external_user_id: "u1".to_owned(),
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

        async fn get_stream(&self, _external_id: &str) -> Result<StreamPayload, ProviderError> {
            Err(ProviderError::StreamUnavailable {
                provider: self.id,
                reason: "stub".to_owned(),
            })
        }

        async fn set_track_like(
            &self,
            _external_id: &str,
            _liked: bool,
        ) -> Result<(), ProviderError> {
            self.like_called.store(true, Ordering::SeqCst);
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
            if self.expire {
                return Err(ProviderError::AuthExpired { provider: self.id });
            }
            Ok(UserLibrarySnapshot {
                liked_tracks: vec![ExternalTrack {
                    provider: self.id,
                    external_id: "ext-1".to_owned(),
                    isrc: Some("USRC17607839".to_owned()),
                    title: "Starlight".to_owned(),
                    artist_names: "Muse".to_owned(),
                    duration_ms: 240_000,
                    cover_url: None,
                    stream_quality: Some("flac".to_owned()),
                    is_liked: true,
                }],
                liked_artists: vec![ExternalArtist {
                    provider: self.id,
                    external_id: "art-1".to_owned(),
                    name: "Muse".to_owned(),
                    avatar_url: None,
                    sample_titles: vec![],
                }],
            })
        }
    }

    #[tokio::test]
    async fn sync_library_indexes_snapshot_and_updates_sync_time() {
        let db = Database::connect_in_memory().await.expect("db init");
        db.upsert_account(
            "acc-ym",
            ProviderId::Yandex,
            None,
            AccountStatus::Active,
            None,
        )
        .await
        .expect("account");

        let like_called = Arc::new(AtomicBool::new(false));
        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(StubSyncProvider {
            id: ProviderId::Yandex,
            expire: false,
            like_called: Arc::clone(&like_called),
        }));

        let evt = sync_provider_library(&db, &registry, ProviderId::Yandex, 1_700_000_500)
            .await
            .expect("sync succeeds");
        assert_eq!(evt.tracks_indexed, 1);
        assert_eq!(evt.artists_indexed, 1);

        let accounts = db.list_accounts().await.expect("accounts");
        assert_eq!(accounts[0].last_sync_at, Some(1_700_000_500));

        let liked = db.get_liked_tracks(10, 0).await.expect("liked");
        assert_eq!(liked.len(), 1);

        let unliked = toggle_track_like_everywhere(&db, &registry, &liked[0].id, false)
            .await
            .expect("unlike succeeds");
        assert!(!unliked.is_liked);
        assert!(like_called.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn sync_library_marks_account_expired_on_auth_error() {
        let db = Database::connect_in_memory().await.expect("db init");
        db.upsert_account("acc-vk", ProviderId::Vk, None, AccountStatus::Active, None)
            .await
            .expect("account");

        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(StubSyncProvider {
            id: ProviderId::Vk,
            expire: true,
            like_called: Arc::new(AtomicBool::new(false)),
        }));

        let err = sync_provider_library(&db, &registry, ProviderId::Vk, 1_700_000_600)
            .await
            .expect_err("auth error expected");
        assert!(matches!(
            err,
            CoreError::Provider(ProviderError::AuthExpired { .. })
        ));

        let accounts = db.list_accounts().await.expect("accounts");
        assert_eq!(accounts[0].status, AccountStatus::Expired);
    }
}
