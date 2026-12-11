//! Library snapshot indexing and background synchronization workers.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::warn;

use crate::db::Database;
use crate::error::{CoreError, ProviderError};
use crate::matcher::{artists_match, normalize_label, transliterate_cyrillic};
use crate::models::{
    AccountStatus, ArtistSyncStatus, CanonicalArtist, CanonicalTrack, ExternalArtist,
    LibraryIndexedEvent, ProviderId, SyncQueueProgressEvent, SyncQueueTask, SyncTaskType,
};
use crate::providers::{MusicProvider, ProviderRegistry};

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

/// Updates a track's local like state and queues cross-provider sync jobs (also
/// applying immediately to connected providers if desired via `process_sync_queue_batch`).
pub async fn toggle_track_like_everywhere(
    db: &Database,
    registry: &ProviderRegistry,
    track_id: &str,
    liked: bool,
) -> Result<CanonicalTrack, CoreError> {
    let track = db.toggle_track_like(track_id, liked).await?;
    let active_providers = list_sync_targets(db, None).await?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0);
    let task_type = if liked {
        SyncTaskType::LikeTrack
    } else {
        SyncTaskType::UnlikeTrack
    };

    for source in &track.sources {
        if !source.is_available || !active_providers.contains(&source.provider) {
            continue;
        }
        if registry.get(source.provider).is_none() {
            continue;
        }
        let _ = db
            .enqueue_sync_task(task_type, &track.id, source.provider, now_unix)
            .await;
    }
    Ok(track)
}

/// Toggles an artist's local like state and queues cross-provider synchronization jobs.
pub async fn toggle_artist_like_and_enqueue(
    db: &Database,
    artist_id: &str,
    liked: bool,
    sync_all_providers: bool,
    now_unix: i64,
) -> Result<CanonicalArtist, CoreError> {
    let active_providers = list_sync_targets(db, None).await?;
    let target_providers = if sync_all_providers {
        active_providers
    } else {
        let artist = db.get_artist(artist_id).await?;
        artist
            .sources
            .into_iter()
            .map(|s| s.provider)
            .filter(|p| active_providers.contains(p))
            .collect()
    };

    db.set_artist_like_and_enqueue(artist_id, liked, &target_providers, now_unix)
        .await
        .map_err(CoreError::from)
}

/// Manually links a provider-specific artist ID to a canonical artist and applies
/// remote like if the canonical artist is currently liked.
pub async fn link_artist_source(
    db: &Database,
    registry: &ProviderRegistry,
    artist_id: &str,
    provider: ProviderId,
    external_id: &str,
) -> Result<CanonicalArtist, CoreError> {
    let clean_ext = external_id.trim();
    if clean_ext.is_empty() {
        return Err(CoreError::Validation(
            "artist externalId must not be empty".to_owned(),
        ));
    }

    let artist = db.get_artist(artist_id).await?;
    let mut is_liked_remote = false;
    let mut sync_status = ArtistSyncStatus::Synced;

    if let Some(adapter) = artist.is_liked.then(|| registry.get(provider)).flatten() {
        match adapter.set_artist_like(clean_ext, true).await {
            Ok(()) => is_liked_remote = true,
            Err(err) => {
                warn!(
                    provider = %provider,
                    error = %err,
                    "manual artist link succeeded locally, remote like enqueued"
                );
                sync_status = ArtistSyncStatus::Pending;
                let now_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
                    .unwrap_or(0);
                let _ = db
                    .enqueue_sync_task(SyncTaskType::LikeArtist, artist_id, provider, now_unix)
                    .await;
            }
        }
    }

    db.upsert_artist_source(artist_id, provider, clean_ext, is_liked_remote, sync_status)
        .await
        .map_err(CoreError::from)
}

/// Searches artist candidates on a single provider for manual linking (`needs_manual_link`).
pub async fn search_artist_candidates(
    registry: &ProviderRegistry,
    provider: ProviderId,
    query: &str,
) -> Result<Vec<ExternalArtist>, CoreError> {
    let clean = query.trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let adapter = registry
        .get(provider)
        .ok_or_else(|| ProviderError::InvalidResponse {
            provider,
            details: "provider adapter not registered".to_owned(),
        })?;
    adapter
        .search_artists(clean, 15)
        .await
        .map_err(CoreError::from)
}

fn provider_semaphore(provider: ProviderId) -> Arc<Semaphore> {
    static PROVIDER_SEMS: std::sync::OnceLock<
        std::sync::Mutex<HashMap<ProviderId, Arc<Semaphore>>>,
    > = std::sync::OnceLock::new();
    let map = PROVIDER_SEMS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(mut guard) = map.lock() {
        return guard
            .entry(provider)
            .or_insert_with(|| Arc::new(Semaphore::new(MAX_CONCURRENT_PER_PROVIDER)))
            .clone();
    }
    Arc::new(Semaphore::new(MAX_CONCURRENT_PER_PROVIDER))
}

/// Processes a batch of due tasks from `sync_queue` with per-provider concurrency caps
/// and exponential backoff on transient failures / `HTTP 429`.
pub async fn process_sync_queue_batch(
    db: &Database,
    registry: &ProviderRegistry,
    now_unix: i64,
) -> Result<SyncQueueProgressEvent, CoreError> {
    let tasks = db.claim_due_sync_tasks(now_unix, 12).await?;
    if tasks.is_empty() {
        return db.sync_queue_progress().await.map_err(CoreError::from);
    }

    let mut join_set = JoinSet::new();

    for task in tasks {
        let Some(adapter) = registry.get(task.target_provider) else {
            let msg = format!("adapter `{}` is not registered", task.target_provider);
            let _ = db
                .reschedule_or_fail_sync_task(
                    task.id,
                    MAX_SYNC_RETRIES,
                    MAX_SYNC_RETRIES,
                    now_unix,
                    &msg,
                )
                .await;
            continue;
        };

        let sem = provider_semaphore(task.target_provider);
        let db_clone = db.clone();

        join_set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            run_single_sync_task(&db_clone, adapter.as_ref(), &task, now_unix).await;
        });
    }

    while let Some(res) = join_set.join_next().await {
        if let Err(err) = res {
            warn!(error = %err, "sync queue worker task panicked");
        }
    }

    db.sync_queue_progress().await.map_err(CoreError::from)
}

async fn run_single_sync_task(
    db: &Database,
    adapter: &dyn MusicProvider,
    task: &SyncQueueTask,
    now_unix: i64,
) {
    let started = std::time::Instant::now();
    let outcome = match task.task_type {
        SyncTaskType::LikeArtist => sync_artist_task(db, adapter, &task.entity_id, true).await,
        SyncTaskType::UnlikeArtist => sync_artist_task(db, adapter, &task.entity_id, false).await,
        SyncTaskType::LikeTrack => sync_track_task(db, adapter, &task.entity_id, true).await,
        SyncTaskType::UnlikeTrack => sync_track_task(db, adapter, &task.entity_id, false).await,
    };

    let elapsed_secs = i64::try_from(started.elapsed().as_secs()).unwrap_or(0);
    let current_unix = now_unix.saturating_add(elapsed_secs);

    match outcome {
        Ok(()) => {
            let _ = db.complete_sync_task(task.id).await;
        }
        Err(ProviderError::AuthExpired { provider }) => {
            let _ = db
                .update_account_status(provider, AccountStatus::Expired)
                .await;
            let _ = db
                .reschedule_or_fail_sync_task(
                    task.id,
                    MAX_SYNC_RETRIES,
                    MAX_SYNC_RETRIES,
                    current_unix,
                    "session expired",
                )
                .await;
            if matches!(
                task.task_type,
                SyncTaskType::LikeArtist | SyncTaskType::UnlikeArtist
            ) {
                let _ = db
                    .clear_pending_artist_sync_status(&task.entity_id, provider)
                    .await;
            }
        }
        Err(ProviderError::RateLimited {
            retry_after_secs,
            provider,
        }) => {
            let next_retry_count = task.retry_count.saturating_add(1);
            let default_delay = 2u64.saturating_pow(next_retry_count.min(10));
            let delay = retry_after_secs.unwrap_or(default_delay);
            let next_at = current_unix.saturating_add(i64::try_from(delay).unwrap_or(60));
            let msg = format!("rate limited by {provider}");
            let _ = db
                .reschedule_or_fail_sync_task(
                    task.id,
                    next_retry_count,
                    MAX_SYNC_RETRIES,
                    next_at,
                    &msg,
                )
                .await;
            if next_retry_count >= MAX_SYNC_RETRIES
                && matches!(
                    task.task_type,
                    SyncTaskType::LikeArtist | SyncTaskType::UnlikeArtist
                )
            {
                let _ = db
                    .clear_pending_artist_sync_status(&task.entity_id, provider)
                    .await;
            }
        }
        Err(err) => {
            let next_retry_count = task.retry_count.saturating_add(1);
            let delay = 2u64.saturating_pow(next_retry_count.min(10));
            let next_at = current_unix.saturating_add(i64::try_from(delay).unwrap_or(60));
            let _ = db
                .reschedule_or_fail_sync_task(
                    task.id,
                    next_retry_count,
                    MAX_SYNC_RETRIES,
                    next_at,
                    &err.to_string(),
                )
                .await;
            if next_retry_count >= MAX_SYNC_RETRIES
                && matches!(
                    task.task_type,
                    SyncTaskType::LikeArtist | SyncTaskType::UnlikeArtist
                )
            {
                let _ = db
                    .clear_pending_artist_sync_status(&task.entity_id, task.target_provider)
                    .await;
            }
        }
    }
}

async fn sync_track_task(
    db: &Database,
    adapter: &dyn MusicProvider,
    track_id: &str,
    liked: bool,
) -> Result<(), ProviderError> {
    let provider = adapter.id();
    let tracks = match db.get_tracks_by_ids(&[track_id.to_owned()]).await {
        Ok(list) => list,
        Err(_) => return Ok(()),
    };
    let Some(track) = tracks.into_iter().next() else {
        return Ok(());
    };
    let Some(source) = track
        .sources
        .iter()
        .find(|s| s.provider == provider && s.is_available)
    else {
        return Ok(());
    };
    adapter.set_track_like(&source.external_id, liked).await
}

fn is_placeholder_artist_id(external_id: &str) -> bool {
    external_id.starts_with("unlinked:")
        || external_id.starts_with("manual:")
        || external_id.starts_with("vk-art:")
}

async fn sync_artist_task(
    db: &Database,
    adapter: &dyn MusicProvider,
    artist_id: &str,
    liked: bool,
) -> Result<(), ProviderError> {
    let provider = adapter.id();
    let artist = match db.get_artist(artist_id).await {
        Ok(a) => a,
        Err(crate::error::StorageError::NotFound { .. }) => return Ok(()),
        Err(err) => {
            return Err(ProviderError::InvalidResponse {
                provider,
                details: format!("db read error: {err}"),
            });
        }
    };

    let real_source = artist
        .sources
        .iter()
        .find(|s| s.provider == provider && !is_placeholder_artist_id(&s.external_id));
    if let Some(src) = real_source {
        adapter.set_artist_like(&src.external_id, liked).await?;
        let _ = db
            .upsert_artist_source(
                artist_id,
                provider,
                &src.external_id,
                liked,
                ArtistSyncStatus::Synced,
            )
            .await;
        return Ok(());
    }

    if !liked {
        let _ = db
            .clear_pending_artist_sync_status(artist_id, provider)
            .await;
        return Ok(());
    }

    let sample_titles = db
        .sample_track_titles_for_artist(&artist.name, 5)
        .await
        .unwrap_or_default();
    let target_artist = ExternalArtist {
        provider,
        external_id: artist.id.clone(),
        name: artist.name.clone(),
        avatar_url: artist.avatar_url.clone(),
        sample_titles,
    };

    let mut candidates = adapter.search_artists(&artist.name, 10).await?;
    if candidates.is_empty() {
        let translit = transliterate_cyrillic(&normalize_label(&artist.name));
        if !translit.is_empty() && !translit.eq_ignore_ascii_case(&artist.name) {
            candidates = adapter.search_artists(&translit, 10).await?;
        }
    }

    let matches: Vec<ExternalArtist> = candidates
        .into_iter()
        .filter(|cand| {
            !is_placeholder_artist_id(&cand.external_id) && artists_match(&target_artist, cand)
        })
        .collect();

    match matches.as_slice() {
        [] => {
            let placeholder = format!("unlinked:{}:{artist_id}", provider.as_str());
            let _ = db
                .upsert_artist_source(
                    artist_id,
                    provider,
                    &placeholder,
                    false,
                    ArtistSyncStatus::NotFound,
                )
                .await;
        }
        [single] => {
            adapter.set_artist_like(&single.external_id, true).await?;
            let _ = db
                .upsert_artist_source(
                    artist_id,
                    provider,
                    &single.external_id,
                    true,
                    ArtistSyncStatus::Synced,
                )
                .await;
        }
        many => {
            let exact_name_hits: Vec<&ExternalArtist> = many
                .iter()
                .filter(|c| normalize_label(&c.name) == normalize_label(&artist.name))
                .collect();
            if exact_name_hits.len() == 1 {
                let best = exact_name_hits[0];
                adapter.set_artist_like(&best.external_id, true).await?;
                let _ = db
                    .upsert_artist_source(
                        artist_id,
                        provider,
                        &best.external_id,
                        true,
                        ArtistSyncStatus::Synced,
                    )
                    .await;
            } else {
                let placeholder = format!("manual:{}:{artist_id}", provider.as_str());
                let _ = db
                    .upsert_artist_source(
                        artist_id,
                        provider,
                        &placeholder,
                        false,
                        ArtistSyncStatus::NeedsManualLink,
                    )
                    .await;
            }
        }
    }

    Ok(())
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
        let prog = process_sync_queue_batch(&db, &registry, i64::MAX)
            .await
            .expect("drain track unlike queue");
        assert_eq!(prog.pending, 0);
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

    struct CrossArtistStub {
        id: ProviderId,
        candidates: Vec<ExternalArtist>,
        rate_limit_once: Arc<AtomicBool>,
        liked_ids: Arc<tokio::sync::Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl MusicProvider for CrossArtistStub {
        fn id(&self) -> ProviderId {
            self.id
        }

        async fn authenticate(
            &self,
            _payload: AuthPayload,
        ) -> Result<AccountProfile, ProviderError> {
            Ok(AccountProfile {
                external_user_id: "u".to_owned(),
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
            if self.rate_limit_once.swap(false, Ordering::SeqCst) {
                return Err(ProviderError::RateLimited {
                    provider: self.id,
                    retry_after_secs: Some(10),
                });
            }
            Ok(self.candidates.clone())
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
            Ok(())
        }

        async fn set_artist_like(
            &self,
            external_id: &str,
            liked: bool,
        ) -> Result<(), ProviderError> {
            if liked {
                self.liked_ids.lock().await.push(external_id.to_owned());
            }
            Ok(())
        }

        async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
            Ok(UserLibrarySnapshot::default())
        }
    }

    #[tokio::test]
    async fn artist_like_sync_queue_matches_retries_and_supports_manual_link() {
        let db = Database::connect_in_memory().await.expect("db init");
        db.upsert_account(
            "acc-ym",
            ProviderId::Yandex,
            None,
            AccountStatus::Active,
            None,
        )
        .await
        .expect("ym");
        db.upsert_account(
            "acc-yt",
            ProviderId::Ytmusic,
            None,
            AccountStatus::Active,
            None,
        )
        .await
        .expect("yt");
        db.upsert_account("acc-vk", ProviderId::Vk, None, AccountStatus::Active, None)
            .await
            .expect("vk");

        db.upsert_external_library_snapshot(
            &[],
            &[ExternalArtist {
                provider: ProviderId::Yandex,
                external_id: "ym-muse".to_owned(),
                name: "Muse".to_owned(),
                avatar_url: None,
                sample_titles: vec![],
            }],
            1_700_000_000,
        )
        .await
        .expect("seed artist");
        let artists = db.list_artists().await.expect("list");
        let artist_id = artists[0].id.clone();

        let yt_liked = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let vk_liked = Arc::new(tokio::sync::Mutex::new(Vec::new()));

        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(CrossArtistStub {
            id: ProviderId::Yandex,
            candidates: vec![],
            rate_limit_once: Arc::new(AtomicBool::new(false)),
            liked_ids: Arc::new(tokio::sync::Mutex::new(Vec::new())),
        }));
        registry.register(Arc::new(CrossArtistStub {
            id: ProviderId::Ytmusic,
            candidates: vec![ExternalArtist {
                provider: ProviderId::Ytmusic,
                external_id: "UC-muse".to_owned(),
                name: "Muse".to_owned(),
                avatar_url: None,
                sample_titles: vec![],
            }],
            rate_limit_once: Arc::new(AtomicBool::new(true)),
            liked_ids: Arc::clone(&yt_liked),
        }));
        registry.register(Arc::new(CrossArtistStub {
            id: ProviderId::Vk,
            candidates: vec![],
            rate_limit_once: Arc::new(AtomicBool::new(false)),
            liked_ids: Arc::clone(&vk_liked),
        }));

        let queued = toggle_artist_like_and_enqueue(&db, &artist_id, true, true, 1_700_000_100)
            .await
            .expect("enqueue");
        assert!(queued.is_liked);

        // Idempotent second call must not create duplicate pending jobs.
        let _ = toggle_artist_like_and_enqueue(&db, &artist_id, true, true, 1_700_000_101)
            .await
            .expect("idempotent enqueue");
        assert_eq!(db.sync_queue_progress().await.expect("prog").pending, 3);

        // First pass: YT hits HTTP 429 and reschedules with Retry-After = 10.
        let prog1 = process_sync_queue_batch(&db, &registry, 1_700_000_102)
            .await
            .expect("batch 1");
        assert_eq!(prog1.pending, 1);

        // Second pass after backoff succeeds and links + likes UC-muse.
        let prog2 = process_sync_queue_batch(&db, &registry, 1_700_000_120)
            .await
            .expect("batch 2");
        assert_eq!(prog2.pending, 0);
        assert_eq!(yt_liked.lock().await.as_slice(), &["UC-muse"]);

        let updated = db.get_artist(&artist_id).await.expect("get artist");
        let vk_src = updated
            .sources
            .iter()
            .find(|s| s.provider == ProviderId::Vk)
            .expect("vk status");
        assert_eq!(vk_src.sync_status, ArtistSyncStatus::NotFound);

        let manual = link_artist_source(&db, &registry, &artist_id, ProviderId::Vk, "vk-muse")
            .await
            .expect("manual link");
        let vk_linked = manual
            .sources
            .iter()
            .find(|s| s.provider == ProviderId::Vk)
            .expect("vk linked");
        assert_eq!(vk_linked.sync_status, ArtistSyncStatus::Synced);
        assert!(vk_linked.is_liked_remote);
        assert_eq!(vk_liked.lock().await.as_slice(), &["vk-muse"]);
    }
}
