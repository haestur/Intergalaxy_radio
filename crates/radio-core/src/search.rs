//! Aggregated search across local SQLite FTS5 and active online providers.

use std::collections::HashMap;

use tokio::task::JoinSet;
use tracing::warn;

use crate::db::Database;
use crate::error::CoreError;
use crate::matcher::{
    deduplicate_artists, deduplicate_tracks, normalize_label, transliterate_cyrillic,
};
use crate::models::{
    AccountStatus, CanonicalArtist, CanonicalTrack, ExternalArtist, ExternalTrack, ProviderId,
    ProviderSearchDiagnostic, SearchResultDto,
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
                    if d.tracks_count == 0 {
                        d.ok = false;
                    }
                    d.error.get_or_insert_with(|| err.to_string());
                }
            }
            Err(err) => warn!(error = %err, "online artist search task panicked"),
        }
    }

    let mut provider_diagnostics: Vec<ProviderSearchDiagnostic> = diag_map.into_values().collect();
    provider_diagnostics.sort_by_key(|d| d.provider.as_str());

    Ok(SearchResultDto {
        local_tracks,
        online_tracks: filter_and_rank_tracks(deduplicate_tracks(raw_tracks), trimmed),
        artists: filter_and_rank_artists(deduplicate_artists(raw_artists), trimmed),
        provider_diagnostics,
    })
}

fn tokenize_normalized(text: &str) -> Vec<String> {
    normalize_label(text)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn word_matches_query_token(word: &str, qt: &str) -> bool {
    if word == qt {
        return true;
    }
    qt.chars().count() >= 4 && word.starts_with(qt)
}

fn score_track_relevance(track: &CanonicalTrack, query: &str) -> (bool, usize, i32) {
    let norm_q = normalize_label(query);
    if norm_q.is_empty() {
        return (true, 1, 0);
    }
    let tr_q = transliterate_cyrillic(&norm_q);
    let q_pairs: Vec<(String, String)> = norm_q
        .split_whitespace()
        .map(|tok| (tok.to_owned(), transliterate_cyrillic(tok)))
        .collect();

    let norm_title = normalize_label(&track.title);
    let tr_title = transliterate_cyrillic(&norm_title);
    let norm_artist = normalize_label(&track.artist_names);
    let tr_artist = transliterate_cyrillic(&norm_artist);

    let title_words: Vec<String> = norm_title.split_whitespace().map(str::to_owned).collect();
    let tr_title_words: Vec<String> = tr_title.split_whitespace().map(str::to_owned).collect();
    let mut combined_words = title_words.clone();
    combined_words.extend(norm_artist.split_whitespace().map(str::to_owned));
    let mut tr_combined_words = tr_title_words.clone();
    tr_combined_words.extend(tr_artist.split_whitespace().map(str::to_owned));

    let all_in_title = q_pairs.iter().all(|(qt, tqt)| {
        title_words.iter().any(|w| word_matches_query_token(w, qt))
            || (!tqt.is_empty()
                && tr_title_words
                    .iter()
                    .any(|w| word_matches_query_token(w, tqt)))
    });
    let all_in_combined = q_pairs.iter().all(|(qt, tqt)| {
        combined_words
            .iter()
            .any(|w| word_matches_query_token(w, qt))
            || (!tqt.is_empty()
                && tr_combined_words
                    .iter()
                    .any(|w| word_matches_query_token(w, tqt)))
    });

    let matched_count = q_pairs
        .iter()
        .filter(|(qt, tqt)| {
            combined_words
                .iter()
                .any(|w| word_matches_query_token(w, qt))
                || (!tqt.is_empty()
                    && tr_combined_words
                        .iter()
                        .any(|w| word_matches_query_token(w, tqt)))
        })
        .count();

    let mut score = i32::try_from(matched_count).unwrap_or(0) * 40;
    if norm_title == norm_q || tr_title == tr_q {
        score += 1000;
    } else if norm_title.contains(&norm_q) || tr_title.contains(&tr_q) {
        score += 450;
    }
    if all_in_title {
        score += 350;
    } else if all_in_combined {
        score += 150;
    }
    if norm_artist == norm_q || tr_artist == tr_q {
        score += 120;
    }
    score += i32::try_from(track.sources.len()).unwrap_or(0) * 20;

    (all_in_combined, matched_count, score)
}

fn filter_and_rank_tracks(tracks: Vec<CanonicalTrack>, query: &str) -> Vec<CanonicalTrack> {
    if normalize_label(query).is_empty() || tracks.is_empty() {
        return tracks;
    }

    let mut scored: Vec<(bool, usize, i32, CanonicalTrack)> = tracks
        .into_iter()
        .map(|track| {
            let (strict_match, matched_count, score) = score_track_relevance(&track, query);
            (strict_match, matched_count, score, track)
        })
        .collect();

    let has_strict = scored.iter().any(|(strict, _, _, _)| *strict);
    if has_strict {
        scored.retain(|(strict, _, _, _)| *strict);
    } else {
        let has_any = scored.iter().any(|(_, matched, _, _)| *matched > 0);
        if has_any {
            scored.retain(|(_, matched, _, _)| *matched > 0);
        }
    }

    scored.sort_by_key(|a| std::cmp::Reverse(a.2));
    scored.into_iter().map(|(_, _, _, track)| track).collect()
}

fn filter_and_rank_artists(artists: Vec<CanonicalArtist>, query: &str) -> Vec<CanonicalArtist> {
    let norm_q = normalize_label(query);
    if norm_q.is_empty() || artists.is_empty() {
        return artists;
    }
    let tr_q = transliterate_cyrillic(&norm_q);
    let q_tokens: Vec<String> = norm_q.split_whitespace().map(str::to_owned).collect();

    let mut scored: Vec<(bool, i32, CanonicalArtist)> = artists
        .into_iter()
        .map(|artist| {
            let norm_name = normalize_label(&artist.name);
            let tr_name = transliterate_cyrillic(&norm_name);
            let words = tokenize_normalized(&artist.name);
            let tr_words = tokenize_normalized(&tr_name);

            let all_tokens = q_tokens.iter().all(|qt| {
                let tqt = transliterate_cyrillic(qt);
                words.iter().any(|w| word_matches_query_token(w, qt))
                    || tr_words.iter().any(|w| word_matches_query_token(w, &tqt))
            });
            let mut score = i32::try_from(artist.sources.len()).unwrap_or(0) * 10;
            if norm_name == norm_q || tr_name == tr_q {
                score += 1000;
            } else if norm_name.contains(&norm_q) || tr_name.contains(&tr_q) {
                score += 400;
            }
            if all_tokens {
                score += 200;
            }
            (all_tokens, score, artist)
        })
        .collect();

    if scored.iter().any(|(strict, _, _)| *strict) {
        scored.retain(|(strict, _, _)| *strict);
    }
    scored.sort_by_key(|a| std::cmp::Reverse(a.1));
    scored.into_iter().map(|(_, _, artist)| artist).collect()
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

    #[test]
    fn relevance_filtering_prioritizes_exact_title_and_drops_unrelated_hits() {
        let exact = CanonicalTrack {
            id: "1".to_owned(),
            isrc: None,
            title: "Black Dog".to_owned(),
            artist_names: "SAMURAI".to_owned(),
            duration_ms: 264_000,
            cover_url: None,
            is_liked: false,
            sources: vec![crate::models::TrackSourceInfo {
                provider: ProviderId::Ytmusic,
                external_id: "yt1".to_owned(),
                stream_quality: None,
                is_available: true,
            }],
        };
        let unrelated = CanonicalTrack {
            id: "2".to_owned(),
            isrc: None,
            title: "Never Fade Away".to_owned(),
            artist_names: "SAMURAI".to_owned(),
            duration_ms: 191_000,
            cover_url: None,
            is_liked: false,
            sources: vec![],
        };
        let snoop = CanonicalTrack {
            id: "3".to_owned(),
            isrc: None,
            title: "Be Nice".to_owned(),
            artist_names: "Black Eyed Peas, Snoop Dogg".to_owned(),
            duration_ms: 228_000,
            cover_url: None,
            is_liked: false,
            sources: vec![],
        };
        let artist_match = CanonicalTrack {
            id: "4".to_owned(),
            isrc: None,
            title: "Internal Panoramas".to_owned(),
            artist_names: "The Black Dog".to_owned(),
            duration_ms: 224_000,
            cover_url: None,
            is_liked: false,
            sources: vec![],
        };

        let candidates = vec![snoop, unrelated, artist_match, exact];
        let ranked = filter_and_rank_tracks(candidates, "Black Dog");
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].title, "Black Dog");
        assert_eq!(ranked[1].title, "Internal Panoramas");
    }
}
