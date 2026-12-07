//! Aggregated search across local SQLite FTS5 and active online providers.

use std::collections::HashMap;

use tokio::task::JoinSet;
use tracing::warn;

use crate::db::Database;
use crate::error::CoreError;
use crate::matcher::{deduplicate_artists, deduplicate_tracks};
use crate::models::{
    AccountStatus, ExternalArtist, ExternalTrack, ProviderId, ProviderSearchDiagnostic,
    SearchResultDto,
};
use crate::providers::ProviderRegistry;

const ONLINE_TRACK_LIMIT: u32 = 20;
const ONLINE_ARTIST_LIMIT: u32 = 10;
const LOCAL_TRACK_LIMIT: u32 = 50;

/// Performs a unified local FTS5 search and, when `include_online` is true,
/// fans out parallel search requests across all active connected providers and
/// deduplicates results via [`crate::matcher`].
pub async fn aggregated_search(
    db: &Database,
    registry: &ProviderRegistry,
    query: &str,
    include_online: bool,
) -> Result<SearchResultDto, CoreError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(SearchResultDto {
            local_tracks: Vec::new(),
            online_tracks: Vec::new(),
            artists: Vec::new(),
            provider_diagnostics: Vec::new(),
        });
    }

    let local_tracks = db.search_local_tracks(trimmed, LOCAL_TRACK_LIMIT).await?;
    if !include_online {
        return Ok(SearchResultDto {
            local_tracks,
            online_tracks: Vec::new(),
            artists: Vec::new(),
            provider_diagnostics: Vec::new(),
        });
    }

    let accounts = db.list_accounts().await?;
    let active_providers: Vec<_> = accounts
        .into_iter()
        .filter(|acc| acc.status == AccountStatus::Active)
        .filter_map(|acc| registry.get(acc.provider))
        .collect();

    if active_providers.is_empty() {
        return Ok(SearchResultDto {
            local_tracks,
            online_tracks: Vec::new(),
            artists: Vec::new(),
            provider_diagnostics: Vec::new(),
        });
    }

    let mut diag_map: HashMap<ProviderId, ProviderSearchDiagnostic> = active_providers
        .iter()
        .map(|p| {
            let pid = p.id();
            (
                pid,
                ProviderSearchDiagnostic {
                    provider: pid,
                    ok: true,
                    tracks_count: 0,
                    artists_count: 0,
                    error: None,
                },
            )
        })
        .collect();

    let mut track_jobs = JoinSet::new();
    let mut artist_jobs = JoinSet::new();
    let q = trimmed.to_owned();

    for provider in active_providers {
        let p_tracks = provider.clone();
        let q_tracks = q.clone();
        track_jobs.spawn(async move {
            let pid = p_tracks.id();
            (
                pid,
                p_tracks.search_tracks(&q_tracks, ONLINE_TRACK_LIMIT).await,
            )
        });

        let p_artists = provider;
        let q_artists = q.clone();
        artist_jobs.spawn(async move {
            let pid = p_artists.id();
            (
                pid,
                p_artists
                    .search_artists(&q_artists, ONLINE_ARTIST_LIMIT)
                    .await,
            )
        });
    }

    let mut raw_tracks: Vec<ExternalTrack> = Vec::new();
    while let Some(joined) = track_jobs.join_next().await {
        match joined {
            Ok((pid, Ok(items))) => {
                if let Some(d) = diag_map.get_mut(&pid) {
                    d.tracks_count = items.len();
                }
                raw_tracks.extend(items);
            }
            Ok((pid, Err(err))) => {
                warn!(provider = %pid, error = %err, "online track search failed");
                if let Some(d) = diag_map.get_mut(&pid) {
                    d.ok = false;
                    d.error = Some(err.to_string());
                }
            }
            Err(err) => warn!(error = %err, "online track search task panicked"),
        }
    }

    let mut raw_artists: Vec<ExternalArtist> = Vec::new();
    while let Some(joined) = artist_jobs.join_next().await {
        match joined {
            Ok((pid, Ok(items))) => {
                if let Some(d) = diag_map.get_mut(&pid) {
                    d.artists_count = items.len();
                }
                raw_artists.extend(items);
            }
            Ok((pid, Err(err))) => {
                warn!(provider = %pid, error = %err, "online artist search failed");
                if let Some(d) = diag_map.get_mut(&pid) {
                    if d.error.is_none() {
                        d.error = Some(err.to_string());
                    }
                }
            }
            Err(err) => warn!(error = %err, "online artist search task panicked"),
        }
    }

    let mut provider_diagnostics: Vec<ProviderSearchDiagnostic> = diag_map.into_values().collect();
    provider_diagnostics.sort_by_key(|d| d.provider.as_str());

    Ok(SearchResultDto {
        local_tracks,
        online_tracks: deduplicate_tracks(raw_tracks),
        artists: deduplicate_artists(raw_artists),
        provider_diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;

    use super::*;
    use crate::error::ProviderError;
    use crate::models::{
        AccountProfile, AuthPayload, ProviderId, StreamPayload, UserLibrarySnapshot,
    };
    use crate::providers::MusicProvider;

    struct StubProvider {
        id: ProviderId,
        tracks: Vec<ExternalTrack>,
        artists: Vec<ExternalArtist>,
    }

    #[async_trait]
    impl MusicProvider for StubProvider {
        fn id(&self) -> ProviderId {
            self.id
        }

        async fn authenticate(&self, _p: AuthPayload) -> Result<AccountProfile, ProviderError> {
            Ok(AccountProfile {
                external_user_id: "stub".to_owned(),
                display_name: Some("Stub".to_owned()),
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
            Ok(self.tracks.clone())
        }

        async fn search_artists(
            &self,
            _query: &str,
            _limit: u32,
        ) -> Result<Vec<ExternalArtist>, ProviderError> {
            Ok(self.artists.clone())
        }

        async fn get_stream(&self, _external_id: &str) -> Result<StreamPayload, ProviderError> {
            Err(ProviderError::StreamUnavailable {
                provider: self.id,
                reason: "stub".to_owned(),
            })
        }

        async fn set_track_like(&self, _id: &str, _liked: bool) -> Result<(), ProviderError> {
            Ok(())
        }

        async fn set_artist_like(&self, _id: &str, _liked: bool) -> Result<(), ProviderError> {
            Ok(())
        }

        async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError> {
            Ok(UserLibrarySnapshot::default())
        }
    }

    #[tokio::test]
    async fn aggregated_search_deduplicates_across_active_providers() {
        let db = Database::connect_in_memory().await.expect("db init");
        db.upsert_account("a1", ProviderId::Spotify, None, AccountStatus::Active, None)
            .await
            .expect("acc 1");
        db.upsert_account("a2", ProviderId::Yandex, None, AccountStatus::Active, None)
            .await
            .expect("acc 2");

        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(StubProvider {
            id: ProviderId::Spotify,
            tracks: vec![ExternalTrack {
                provider: ProviderId::Spotify,
                external_id: "sp-1".to_owned(),
                isrc: Some("USRC17607839".to_owned()),
                title: "Starlight (Remastered)".to_owned(),
                artist_names: "Muse".to_owned(),
                duration_ms: 240_000,
                cover_url: None,
                stream_quality: Some("ogg_320".to_owned()),
                is_liked: false,
            }],
            artists: vec![ExternalArtist {
                provider: ProviderId::Spotify,
                external_id: "sp-a1".to_owned(),
                name: "Muse".to_owned(),
                avatar_url: None,
                sample_titles: vec![],
            }],
        }));
        registry.register(Arc::new(StubProvider {
            id: ProviderId::Yandex,
            tracks: vec![ExternalTrack {
                provider: ProviderId::Yandex,
                external_id: "ym-1".to_owned(),
                isrc: Some("USRC17607839".to_owned()),
                title: "Starlight".to_owned(),
                artist_names: "Muse".to_owned(),
                duration_ms: 240_500,
                cover_url: Some("https://img.example.com/1.jpg".to_owned()),
                stream_quality: Some("flac".to_owned()),
                is_liked: true,
            }],
            artists: vec![ExternalArtist {
                provider: ProviderId::Yandex,
                external_id: "ym-a1".to_owned(),
                name: "Muse".to_owned(),
                avatar_url: None,
                sample_titles: vec![],
            }],
        }));

        let res = aggregated_search(&db, &registry, "Starlight", true)
            .await
            .expect("search succeeds");
        assert_eq!(res.online_tracks.len(), 1);
        assert_eq!(res.online_tracks[0].sources.len(), 2);
        assert!(res.online_tracks[0].is_liked);
        assert_eq!(res.artists.len(), 1);
        assert_eq!(res.artists[0].sources.len(), 2);
        assert_eq!(res.provider_diagnostics.len(), 2);
    }
}
