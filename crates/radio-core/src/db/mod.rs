//! SQLite database pool, migrations, and core repository operations.

use std::collections::HashMap;
use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

use crate::error::StorageError;
use crate::matcher::{artists_match, normalize_isrc, normalize_label, tracks_match};
use crate::models::{
    AccountDto, AccountStatus, ArtistSourceInfo, ArtistSyncStatus, CanonicalArtist, CanonicalTrack,
    ExportedPlaylist, ExportedPlaylistItem, ExternalArtist, ExternalTrack, PlaylistDto,
    PlaylistItemDto, ProviderId, SyncQueueProgressEvent, SyncQueueTask, SyncTaskType,
    TrackCandidateDto, TrackSourceInfo,
};

/// Embedded SQLx migrations from `crates/radio-core/src/db/migrations`.
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./src/db/migrations");

/// Async SQLite database handle backed by a [`SqlitePool`].
#[derive(Debug, Clone)]
pub struct Database {
    pool: SqlitePool,
}

#[derive(Debug, FromRow)]
struct AccountRow {
    id: String,
    provider: String,
    display_name: Option<String>,
    status: String,
    last_sync_at: Option<i64>,
}

#[derive(Debug, FromRow)]
struct TrackRow {
    id: String,
    isrc: Option<String>,
    title: String,
    artist_names: String,
    duration_ms: i64,
    cover_url: Option<String>,
    is_liked: i64,
}

#[derive(Debug, FromRow)]
struct TrackSourceRow {
    track_id: String,
    provider: String,
    external_id: String,
    stream_quality: Option<String>,
    is_available: i64,
}

#[derive(Debug, FromRow)]
struct ArtistRow {
    id: String,
    name: String,
    avatar_url: Option<String>,
    is_liked: i64,
}

#[derive(Debug, FromRow)]
struct ArtistSourceRow {
    artist_id: String,
    provider: String,
    external_id: String,
    is_liked_remote: i64,
    sync_status: String,
}

#[derive(Debug, FromRow)]
struct PlaylistRow {
    id: String,
    title: String,
    description: Option<String>,
    cover_url: Option<String>,
    created_at: i64,
    updated_at: i64,
    item_count: i64,
}

#[derive(Debug, FromRow)]
struct PlaylistItemRow {
    id: String,
    playlist_id: String,
    preferred_provider: String,
    position: i64,
    added_at: i64,
    track_id: String,
    isrc: Option<String>,
    title: String,
    artist_names: String,
    duration_ms: i64,
    cover_url: Option<String>,
    is_liked: i64,
}

impl Database {
    /// Opens or creates a file-backed SQLite database with WAL mode and foreign keys enabled,
    /// then applies pending migrations.
    pub async fn connect(path: &Path) -> Result<Self, StorageError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(std::time::Duration::from_secs(5))
            .foreign_keys(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await?;

        MIGRATOR.run(&pool).await?;
        let _ = sqlx::query("UPDATE sync_queue SET status = 'pending' WHERE status = 'processing'")
            .execute(&pool)
            .await;
        Ok(Self { pool })
    }

    /// Creates an isolated in-memory SQLite database (`sqlite::memory:`) with foreign keys
    /// enabled and applies all migrations.
    pub async fn connect_in_memory() -> Result<Self, StorageError> {
        let options = SqliteConnectOptions::new()
            .filename(":memory:")
            .foreign_keys(true);

        // Single connection ensures all queries share the same in-memory database.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;

        MIGRATOR.run(&pool).await?;
        Ok(Self { pool })
    }

    /// Returns a reference to the underlying [`SqlitePool`].
    #[must_use]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Lists all connected or configured accounts ordered by provider name.
    pub async fn list_accounts(&self) -> Result<Vec<AccountDto>, StorageError> {
        let rows: Vec<AccountRow> = sqlx::query_as(
            "SELECT id, provider, display_name, status, last_sync_at FROM accounts ORDER BY provider ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter().map(TryInto::try_into).collect()
    }

    /// Inserts or updates a provider account record (without storing any secrets).
    pub async fn upsert_account(
        &self,
        id: &str,
        provider: ProviderId,
        display_name: Option<&str>,
        status: AccountStatus,
        last_sync_at: Option<i64>,
    ) -> Result<AccountDto, StorageError> {
        sqlx::query(
            "INSERT INTO accounts (id, provider, display_name, status, last_sync_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(provider) DO UPDATE SET
                display_name = excluded.display_name,
                status = excluded.status,
                last_sync_at = COALESCE(excluded.last_sync_at, accounts.last_sync_at)",
        )
        .bind(id)
        .bind(provider.as_str())
        .bind(display_name)
        .bind(status.as_str())
        .bind(last_sync_at)
        .execute(&self.pool)
        .await?;

        let row: AccountRow = sqlx::query_as(
            "SELECT id, provider, display_name, status, last_sync_at
             FROM accounts
             WHERE provider = ?",
        )
        .bind(provider.as_str())
        .fetch_one(&self.pool)
        .await?;

        row.try_into()
    }

    /// Updates the connection status of an existing provider account.
    pub async fn update_account_status(
        &self,
        provider: ProviderId,
        status: AccountStatus,
    ) -> Result<(), StorageError> {
        sqlx::query("UPDATE accounts SET status = ? WHERE provider = ?")
            .bind(status.as_str())
            .bind(provider.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Updates `last_sync_at` after indexing a provider library snapshot.
    pub async fn update_account_sync_time(
        &self,
        provider: ProviderId,
        last_sync_at: i64,
    ) -> Result<(), StorageError> {
        sqlx::query("UPDATE accounts SET last_sync_at = ? WHERE provider = ?")
            .bind(last_sync_at)
            .bind(provider.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Removes a provider account record from SQLite.
    pub async fn delete_account(&self, provider: ProviderId) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM accounts WHERE provider = ?")
            .bind(provider.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Lists liked canonical tracks with pagination.
    pub async fn get_liked_tracks(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<CanonicalTrack>, StorageError> {
        let rows: Vec<TrackRow> = sqlx::query_as(
            "SELECT id, isrc, title, artist_names, duration_ms, cover_url, is_liked
             FROM tracks
             WHERE is_liked = 1
             ORDER BY added_at DESC
             LIMIT ? OFFSET ?",
        )
        .bind(i64::from(limit))
        .bind(i64::from(offset))
        .fetch_all(&self.pool)
        .await?;

        self.hydrate_tracks(rows).await
    }

    /// Searches local tracks via the `tracks_fts` FTS5 index.
    pub async fn search_local_tracks(
        &self,
        query: &str,
        limit: u32,
    ) -> Result<Vec<CanonicalTrack>, StorageError> {
        let Some(fts_query) = sanitize_fts5_query(query) else {
            return Ok(Vec::new());
        };

        let rows: Vec<TrackRow> = sqlx::query_as(
            "SELECT t.id, t.isrc, t.title, t.artist_names, t.duration_ms, t.cover_url, t.is_liked
             FROM tracks_fts f
             JOIN tracks t ON t.rowid = f.rowid
             WHERE tracks_fts MATCH ?
             ORDER BY bm25(tracks_fts)
             LIMIT ?",
        )
        .bind(fts_query)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;

        self.hydrate_tracks(rows).await
    }

    /// Lists all known canonical artists with their per-provider link metadata.
    pub async fn list_artists(&self) -> Result<Vec<CanonicalArtist>, StorageError> {
        let artist_rows: Vec<ArtistRow> = sqlx::query_as(
            "SELECT id, name, avatar_url, is_liked FROM artists ORDER BY name COLLATE NOCASE ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        if artist_rows.is_empty() {
            return Ok(Vec::new());
        }

        let source_rows: Vec<ArtistSourceRow> = sqlx::query_as(
            "SELECT artist_id, provider, external_id, is_liked_remote, sync_status FROM artist_sources",
        )
        .fetch_all(&self.pool)
        .await?;

        let mut sources_by_artist: HashMap<String, Vec<ArtistSourceInfo>> = HashMap::new();
        for row in source_rows {
            let provider = ProviderId::from_db_str(&row.provider).ok_or_else(|| {
                StorageError::InvalidData(format!("unknown provider `{}`", row.provider))
            })?;
            let sync_status = parse_artist_sync_status(&row.sync_status)?;
            sources_by_artist
                .entry(row.artist_id)
                .or_default()
                .push(ArtistSourceInfo {
                    provider,
                    external_id: row.external_id,
                    is_liked_remote: row.is_liked_remote != 0,
                    sync_status,
                });
        }

        Ok(artist_rows
            .into_iter()
            .map(|row| {
                let sources = sources_by_artist.remove(&row.id).unwrap_or_default();
                CanonicalArtist {
                    id: row.id,
                    name: row.name,
                    avatar_url: row.avatar_url,
                    is_liked: row.is_liked != 0,
                    sources,
                }
            })
            .collect())
    }

    /// Lists all hybrid playlists along with their current track counts.
    pub async fn list_playlists(&self) -> Result<Vec<PlaylistDto>, StorageError> {
        let rows: Vec<PlaylistRow> = sqlx::query_as(
            "SELECT p.id, p.title, p.description, p.cover_url, p.created_at, p.updated_at,
                    COUNT(pi.id) AS item_count
             FROM playlists p
             LEFT JOIN playlist_items pi ON pi.playlist_id = p.id
             GROUP BY p.id
             ORDER BY p.updated_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| PlaylistDto {
                id: r.id,
                title: r.title,
                description: r.description,
                cover_url: r.cover_url,
                created_at: r.created_at,
                updated_at: r.updated_at,
                item_count: u32::try_from(r.item_count.max(0)).unwrap_or(u32::MAX),
            })
            .collect())
    }

    /// Creates a new empty hybrid playlist and returns its DTO.
    pub async fn create_playlist(
        &self,
        id: &str,
        title: &str,
        description: Option<&str>,
        now_unix: i64,
    ) -> Result<PlaylistDto, StorageError> {
        sqlx::query(
            "INSERT INTO playlists (id, title, description, cover_url, created_at, updated_at)
             VALUES (?, ?, ?, NULL, ?, ?)",
        )
        .bind(id)
        .bind(title)
        .bind(description)
        .bind(now_unix)
        .bind(now_unix)
        .execute(&self.pool)
        .await?;

        Ok(PlaylistDto {
            id: id.to_owned(),
            title: title.to_owned(),
            description: description.map(str::to_owned),
            cover_url: None,
            created_at: now_unix,
            updated_at: now_unix,
            item_count: 0,
        })
    }

    /// Toggles the local `is_liked` flag on a canonical track and returns the updated track.
    pub async fn toggle_track_like(
        &self,
        track_id: &str,
        liked: bool,
    ) -> Result<CanonicalTrack, StorageError> {
        let updated = sqlx::query("UPDATE tracks SET is_liked = ? WHERE id = ?")
            .bind(i64::from(liked))
            .bind(track_id)
            .execute(&self.pool)
            .await?;
        if updated.rows_affected() == 0 {
            return Err(StorageError::NotFound {
                entity: "track",
                id: track_id.to_owned(),
            });
        }

        let row: TrackRow = sqlx::query_as(
            "SELECT id, isrc, title, artist_names, duration_ms, cover_url, is_liked
             FROM tracks WHERE id = ?",
        )
        .bind(track_id)
        .fetch_one(&self.pool)
        .await?;

        self.hydrate_tracks(vec![row])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::NotFound {
                entity: "track",
                id: track_id.to_owned(),
            })
    }

    /// Lists ordered items inside a hybrid playlist with hydrated canonical tracks.
    pub async fn list_playlist_items(
        &self,
        playlist_id: &str,
    ) -> Result<Vec<PlaylistItemDto>, StorageError> {
        let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM playlists WHERE id = ?")
            .bind(playlist_id)
            .fetch_optional(&self.pool)
            .await?;
        if exists.is_none() {
            return Err(StorageError::NotFound {
                entity: "playlist",
                id: playlist_id.to_owned(),
            });
        }

        let rows: Vec<PlaylistItemRow> = sqlx::query_as(
            "SELECT pi.id, pi.playlist_id, pi.preferred_provider, pi.position, pi.added_at,
                    t.id AS track_id, t.isrc, t.title, t.artist_names,
                    t.duration_ms, t.cover_url, t.is_liked
             FROM playlist_items pi
             JOIN tracks t ON t.id = pi.track_id
             WHERE pi.playlist_id = ?
             ORDER BY pi.position ASC, pi.added_at ASC",
        )
        .bind(playlist_id)
        .fetch_all(&self.pool)
        .await?;

        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let track_rows: Vec<TrackRow> = rows
            .iter()
            .map(|r| TrackRow {
                id: r.track_id.clone(),
                isrc: r.isrc.clone(),
                title: r.title.clone(),
                artist_names: r.artist_names.clone(),
                duration_ms: r.duration_ms,
                cover_url: r.cover_url.clone(),
                is_liked: r.is_liked,
            })
            .collect();
        let hydrated: HashMap<String, CanonicalTrack> = self
            .hydrate_tracks(track_rows)
            .await?
            .into_iter()
            .map(|t| (t.id.clone(), t))
            .collect();

        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let preferred_provider =
                ProviderId::from_db_str(&row.preferred_provider).ok_or_else(|| {
                    StorageError::InvalidData(format!(
                        "unknown preferred provider `{}`",
                        row.preferred_provider
                    ))
                })?;
            let track =
                hydrated
                    .get(&row.track_id)
                    .cloned()
                    .ok_or_else(|| StorageError::NotFound {
                        entity: "track",
                        id: row.track_id,
                    })?;
            items.push(PlaylistItemDto {
                id: row.id,
                playlist_id: row.playlist_id,
                preferred_provider,
                position: u32::try_from(row.position.max(0)).unwrap_or(0),
                added_at: row.added_at,
                track,
            });
        }
        Ok(items)
    }

    /// Adds a track candidate (persisting and deduplicating sources) to a hybrid playlist.
    pub async fn add_track_to_playlist(
        &self,
        playlist_id: &str,
        candidate: &TrackCandidateDto,
        preferred_provider: ProviderId,
        now_unix: i64,
    ) -> Result<PlaylistItemDto, StorageError> {
        let mut tx = self.pool.begin().await?;
        let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM playlists WHERE id = ?")
            .bind(playlist_id)
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Err(StorageError::NotFound {
                entity: "playlist",
                id: playlist_id.to_owned(),
            });
        }

        let item = add_track_to_playlist_tx(
            &mut tx,
            playlist_id,
            candidate,
            preferred_provider,
            now_unix,
        )
        .await?;
        tx.commit().await?;
        Ok(item)
    }

    /// Removes a track item from a hybrid playlist and compacts item positions.
    pub async fn remove_playlist_item(
        &self,
        playlist_id: &str,
        item_id: &str,
        now_unix: i64,
    ) -> Result<(), StorageError> {
        let mut tx = self.pool.begin().await?;
        let res = sqlx::query("DELETE FROM playlist_items WHERE id = ? AND playlist_id = ?")
            .bind(item_id)
            .bind(playlist_id)
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StorageError::NotFound {
                entity: "playlist_item",
                id: item_id.to_owned(),
            });
        }

        let ids: Vec<(String,)> = sqlx::query_as(
            "SELECT id FROM playlist_items WHERE playlist_id = ?
             ORDER BY position ASC, added_at ASC",
        )
        .bind(playlist_id)
        .fetch_all(&mut *tx)
        .await?;

        for (idx, (id,)) in ids.into_iter().enumerate() {
            let pos = i64::try_from(idx).unwrap_or(0);
            sqlx::query("UPDATE playlist_items SET position = ? WHERE id = ?")
                .bind(pos)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }

        sqlx::query("UPDATE playlists SET updated_at = ? WHERE id = ?")
            .bind(now_unix)
            .bind(playlist_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Moves a playlist item to `new_position` and updates ordering in a transaction.
    pub async fn reorder_playlist_item(
        &self,
        playlist_id: &str,
        item_id: &str,
        new_position: u32,
        now_unix: i64,
    ) -> Result<(), StorageError> {
        let mut tx = self.pool.begin().await?;
        let mut ids: Vec<String> = sqlx::query_as::<_, (String,)>(
            "SELECT id FROM playlist_items WHERE playlist_id = ?
             ORDER BY position ASC, added_at ASC",
        )
        .bind(playlist_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();

        let Some(current_idx) = ids.iter().position(|id| id == item_id) else {
            return Err(StorageError::NotFound {
                entity: "playlist_item",
                id: item_id.to_owned(),
            });
        };

        let moved = ids.remove(current_idx);
        let target_idx = (new_position as usize).min(ids.len());
        ids.insert(target_idx, moved);

        for (idx, id) in ids.into_iter().enumerate() {
            let pos = i64::try_from(idx).unwrap_or(0);
            sqlx::query("UPDATE playlist_items SET position = ? WHERE id = ?")
                .bind(pos)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }

        sqlx::query("UPDATE playlists SET updated_at = ? WHERE id = ?")
            .bind(now_unix)
            .bind(playlist_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Exports a hybrid playlist and all track source bindings into portable JSON.
    pub async fn export_playlist_json(&self, playlist_id: &str) -> Result<String, StorageError> {
        let row: Option<(String, Option<String>)> =
            sqlx::query_as("SELECT title, description FROM playlists WHERE id = ?")
                .bind(playlist_id)
                .fetch_optional(&self.pool)
                .await?;
        let Some((title, description)) = row else {
            return Err(StorageError::NotFound {
                entity: "playlist",
                id: playlist_id.to_owned(),
            });
        };

        let playlist_items = self.list_playlist_items(playlist_id).await?;
        let items = playlist_items
            .into_iter()
            .map(|item| ExportedPlaylistItem {
                preferred_provider: item.preferred_provider,
                isrc: item.track.isrc,
                title: item.track.title,
                artist_names: item.track.artist_names,
                duration_ms: item.track.duration_ms,
                cover_url: item.track.cover_url,
                sources: item.track.sources,
            })
            .collect();

        let exported = ExportedPlaylist {
            version: 1,
            title,
            description,
            items,
        };
        serde_json::to_string_pretty(&exported)
            .map_err(|err| StorageError::InvalidData(format!("playlist JSON encode failed: {err}")))
    }

    /// Imports a portable JSON playlist into SQLite, deduplicating tracks and sources.
    pub async fn import_playlist_json(
        &self,
        raw_json: &str,
        now_unix: i64,
    ) -> Result<PlaylistDto, StorageError> {
        let parsed: ExportedPlaylist = serde_json::from_str(raw_json)
            .map_err(|err| StorageError::InvalidData(format!("invalid playlist JSON: {err}")))?;
        let clean_title = parsed.title.trim();
        if clean_title.is_empty() {
            return Err(StorageError::InvalidData(
                "imported playlist title must not be empty".to_owned(),
            ));
        }

        let clean_desc = parsed
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let playlist_id = Uuid::new_v4().to_string();
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO playlists (id, title, description, cover_url, created_at, updated_at)
             VALUES (?, ?, ?, NULL, ?, ?)",
        )
        .bind(&playlist_id)
        .bind(clean_title)
        .bind(clean_desc.as_deref())
        .bind(now_unix)
        .bind(now_unix)
        .execute(&mut *tx)
        .await?;

        let mut added_count = 0u32;
        for item in parsed.items {
            if item.title.trim().is_empty() {
                continue;
            }
            let primary = item
                .sources
                .iter()
                .find(|s| s.provider == item.preferred_provider)
                .or_else(|| item.sources.first());
            let Some(primary_src) = primary else {
                continue;
            };
            let candidate = TrackCandidateDto {
                track_id: None,
                isrc: item.isrc,
                title: item.title,
                artist_names: item.artist_names,
                duration_ms: item.duration_ms,
                cover_url: item.cover_url,
                external_id: primary_src.external_id.clone(),
                stream_quality: primary_src.stream_quality.clone(),
                extra_sources: item.sources.clone(),
            };
            add_track_to_playlist_tx(
                &mut tx,
                &playlist_id,
                &candidate,
                primary_src.provider,
                now_unix,
            )
            .await?;
            added_count = added_count.saturating_add(1);
        }

        tx.commit().await?;
        Ok(PlaylistDto {
            id: playlist_id,
            title: clean_title.to_owned(),
            description: clean_desc,
            cover_url: None,
            created_at: now_unix,
            updated_at: now_unix,
            item_count: added_count,
        })
    }

    /// Persists a provider's liked tracks and artists into SQLite with matcher deduplication.
    pub async fn upsert_external_library_snapshot(
        &self,
        tracks: &[ExternalTrack],
        artists: &[ExternalArtist],
        now_unix: i64,
    ) -> Result<(usize, usize), StorageError> {
        let mut tx = self.pool.begin().await?;
        let mut existing_tracks = load_existing_tracks_tx(&mut tx).await?;
        let mut source_to_track = load_track_source_map_tx(&mut tx).await?;

        let mut tracks_indexed = 0usize;
        for ext in tracks {
            if ext.title.trim().is_empty() {
                continue;
            }
            let track_id = upsert_external_track_tx(
                &mut tx,
                ext,
                &mut existing_tracks,
                &mut source_to_track,
                now_unix,
            )
            .await?;
            if ext.is_liked {
                sqlx::query("UPDATE tracks SET is_liked = 1 WHERE id = ?")
                    .bind(&track_id)
                    .execute(&mut *tx)
                    .await?;
            }
            tracks_indexed += 1;
        }

        let mut existing_artists = load_existing_artists_tx(&mut tx).await?;
        let mut source_to_artist = load_artist_source_map_tx(&mut tx).await?;
        let mut artists_indexed = 0usize;
        for ext in artists {
            if ext.name.trim().is_empty() {
                continue;
            }
            upsert_external_artist_tx(&mut tx, ext, &mut existing_artists, &mut source_to_artist)
                .await?;
            artists_indexed += 1;
        }

        tx.commit().await?;
        Ok((tracks_indexed, artists_indexed))
    }

    /// Fetches a single canonical artist by ID with all provider link records.
    pub async fn get_artist(&self, artist_id: &str) -> Result<CanonicalArtist, StorageError> {
        let row: Option<ArtistRow> =
            sqlx::query_as("SELECT id, name, avatar_url, is_liked FROM artists WHERE id = ?")
                .bind(artist_id)
                .fetch_optional(&self.pool)
                .await?;
        let Some(artist_row) = row else {
            return Err(StorageError::NotFound {
                entity: "artist",
                id: artist_id.to_owned(),
            });
        };

        let source_rows: Vec<ArtistSourceRow> = sqlx::query_as(
            "SELECT artist_id, provider, external_id, is_liked_remote, sync_status
             FROM artist_sources WHERE artist_id = ?",
        )
        .bind(artist_id)
        .fetch_all(&self.pool)
        .await?;

        let mut sources = Vec::with_capacity(source_rows.len());
        for src in source_rows {
            let provider = ProviderId::from_db_str(&src.provider).ok_or_else(|| {
                StorageError::InvalidData(format!("unknown provider `{}`", src.provider))
            })?;
            sources.push(ArtistSourceInfo {
                provider,
                external_id: src.external_id,
                is_liked_remote: src.is_liked_remote != 0,
                sync_status: parse_artist_sync_status(&src.sync_status)?,
            });
        }

        Ok(CanonicalArtist {
            id: artist_row.id,
            name: artist_row.name,
            avatar_url: artist_row.avatar_url,
            is_liked: artist_row.is_liked != 0,
            sources,
        })
    }

    /// Collects sample local track titles for catalog confirmation during artist matching.
    pub async fn sample_track_titles_for_artist(
        &self,
        artist_name: &str,
        limit: u32,
    ) -> Result<Vec<String>, StorageError> {
        let norm = normalize_label(artist_name);
        if norm.is_empty() {
            return Ok(Vec::new());
        }
        let escaped = artist_name
            .trim()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT title FROM tracks WHERE artist_names LIKE ? ESCAPE '\\' LIMIT ?",
        )
        .bind(pattern)
        .bind(i64::from(limit.clamp(1, 20)))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(t,)| t).collect())
    }

    /// Enqueues or refreshes a pending task in `sync_queue` without overwriting an active
    /// `processing` row (inserts a new pending row if one is currently in flight).
    pub async fn enqueue_sync_task(
        &self,
        task_type: SyncTaskType,
        entity_id: &str,
        provider: ProviderId,
        now_unix: i64,
    ) -> Result<(), StorageError> {
        let p_str = provider.as_str();
        let existing_pending: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM sync_queue
             WHERE entity_id = ? AND target_provider = ? AND status = 'pending'",
        )
        .bind(entity_id)
        .bind(p_str)
        .fetch_optional(&self.pool)
        .await?;

        if let Some((task_id,)) = existing_pending {
            sqlx::query(
                "UPDATE sync_queue
                 SET task_type = ?, retry_count = 0, next_retry_at = 0, error_message = NULL
                 WHERE id = ? AND status = 'pending'",
            )
            .bind(task_type.as_str())
            .bind(task_id)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO sync_queue
                 (task_type, entity_id, target_provider, status, retry_count, next_retry_at, created_at)
                 VALUES (?, ?, ?, 'pending', 0, 0, ?)",
            )
            .bind(task_type.as_str())
            .bind(entity_id)
            .bind(p_str)
            .bind(now_unix)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Resets a stuck `'pending'` artist source sync status back to `'not_found'` (for
    /// placeholders) or `'synced'` (for linked sources).
    pub async fn clear_pending_artist_sync_status(
        &self,
        artist_id: &str,
        provider: ProviderId,
    ) -> Result<(), StorageError> {
        let p_str = provider.as_str();
        sqlx::query(
            "UPDATE artist_sources
             SET sync_status = CASE
                 WHEN external_id LIKE 'unlinked:%' THEN 'not_found'
                 WHEN external_id LIKE 'manual:%' THEN 'needs_manual_link'
                 ELSE 'synced'
             END
             WHERE artist_id = ? AND provider = ? AND sync_status = 'pending'",
        )
        .bind(artist_id)
        .bind(p_str)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Updates an artist's local like state and atomically enqueues cross-provider sync jobs.
    pub async fn set_artist_like_and_enqueue(
        &self,
        artist_id: &str,
        liked: bool,
        target_providers: &[ProviderId],
        now_unix: i64,
    ) -> Result<CanonicalArtist, StorageError> {
        let mut tx = self.pool.begin().await?;
        let res = sqlx::query("UPDATE artists SET is_liked = ? WHERE id = ?")
            .bind(i64::from(liked))
            .bind(artist_id)
            .execute(&mut *tx)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StorageError::NotFound {
                entity: "artist",
                id: artist_id.to_owned(),
            });
        }

        let task_type = if liked {
            SyncTaskType::LikeArtist
        } else {
            SyncTaskType::UnlikeArtist
        };

        for provider in target_providers {
            let p_str = provider.as_str();
            sqlx::query(
                "UPDATE artist_sources SET sync_status = 'pending'
                 WHERE artist_id = ? AND provider = ?",
            )
            .bind(artist_id)
            .bind(p_str)
            .execute(&mut *tx)
            .await?;

            let existing_pending: Option<(i64,)> = sqlx::query_as(
                "SELECT id FROM sync_queue
                 WHERE entity_id = ? AND target_provider = ? AND status = 'pending'",
            )
            .bind(artist_id)
            .bind(p_str)
            .fetch_optional(&mut *tx)
            .await?;

            if let Some((task_id,)) = existing_pending {
                sqlx::query(
                    "UPDATE sync_queue
                     SET task_type = ?, retry_count = 0,
                         next_retry_at = 0, error_message = NULL
                     WHERE id = ? AND status = 'pending'",
                )
                .bind(task_type.as_str())
                .bind(task_id)
                .execute(&mut *tx)
                .await?;
            } else {
                sqlx::query(
                    "INSERT INTO sync_queue
                     (task_type, entity_id, target_provider, status, retry_count, next_retry_at, created_at)
                     VALUES (?, ?, ?, 'pending', 0, 0, ?)",
                )
                .bind(task_type.as_str())
                .bind(artist_id)
                .bind(p_str)
                .bind(now_unix)
                .execute(&mut *tx)
                .await?;
            }
        }

        tx.commit().await?;
        self.get_artist(artist_id).await
    }

    /// Creates or replaces a provider source link for an artist.
    pub async fn upsert_artist_source(
        &self,
        artist_id: &str,
        provider: ProviderId,
        external_id: &str,
        is_liked_remote: bool,
        sync_status: ArtistSyncStatus,
    ) -> Result<CanonicalArtist, StorageError> {
        let mut tx = self.pool.begin().await?;
        let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM artists WHERE id = ?")
            .bind(artist_id)
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Err(StorageError::NotFound {
                entity: "artist",
                id: artist_id.to_owned(),
            });
        }

        let p_str = provider.as_str();
        sqlx::query("DELETE FROM artist_sources WHERE artist_id = ? AND provider = ?")
            .bind(artist_id)
            .bind(p_str)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM artist_sources WHERE provider = ? AND external_id = ?")
            .bind(p_str)
            .bind(external_id)
            .execute(&mut *tx)
            .await?;

        let src_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO artist_sources
             (id, artist_id, provider, external_id, is_liked_remote, sync_status)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(src_id)
        .bind(artist_id)
        .bind(p_str)
        .bind(external_id)
        .bind(i64::from(is_liked_remote))
        .bind(sync_status.as_str())
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        self.get_artist(artist_id).await
    }

    /// Claims up to `limit` due `pending` tasks from `sync_queue` and marks them `processing`.
    pub async fn claim_due_sync_tasks(
        &self,
        now_unix: i64,
        limit: u32,
    ) -> Result<Vec<SyncQueueTask>, StorageError> {
        #[derive(FromRow)]
        struct SyncRow {
            id: i64,
            task_type: String,
            entity_id: String,
            target_provider: String,
            retry_count: i64,
        }

        let mut tx = self.pool.begin().await?;
        let rows: Vec<SyncRow> = sqlx::query_as(
            "SELECT id, task_type, entity_id, target_provider, retry_count
             FROM sync_queue
             WHERE status = 'pending' AND next_retry_at <= ?
             ORDER BY id ASC
             LIMIT ?",
        )
        .bind(now_unix)
        .bind(i64::from(limit.clamp(1, 50)))
        .fetch_all(&mut *tx)
        .await?;

        let mut claimed = Vec::with_capacity(rows.len());
        for row in rows {
            let task_type = SyncTaskType::from_db_str(&row.task_type).ok_or_else(|| {
                StorageError::InvalidData(format!("unknown sync task_type `{}`", row.task_type))
            })?;
            let target_provider =
                ProviderId::from_db_str(&row.target_provider).ok_or_else(|| {
                    StorageError::InvalidData(format!("unknown provider `{}`", row.target_provider))
                })?;

            sqlx::query(
                "UPDATE sync_queue SET status = 'processing' WHERE id = ? AND status = 'pending'",
            )
            .bind(row.id)
            .execute(&mut *tx)
            .await?;

            claimed.push(SyncQueueTask {
                id: row.id,
                task_type,
                entity_id: row.entity_id,
                target_provider,
                retry_count: u32::try_from(row.retry_count.max(0)).unwrap_or(0),
            });
        }

        tx.commit().await?;
        Ok(claimed)
    }

    /// Marks a `sync_queue` task as completed (`done`).
    pub async fn complete_sync_task(&self, task_id: i64) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE sync_queue SET status = 'done', error_message = NULL
             WHERE id = ? AND status = 'processing'",
        )
        .bind(task_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Reschedules a failed task with backoff or marks it permanently `failed` after `max_retries`.
    pub async fn reschedule_or_fail_sync_task(
        &self,
        task_id: i64,
        next_retry_count: u32,
        max_retries: u32,
        next_retry_at: i64,
        error_message: &str,
    ) -> Result<(), StorageError> {
        let new_status = if next_retry_count >= max_retries {
            "failed"
        } else {
            "pending"
        };
        sqlx::query(
            "UPDATE sync_queue
             SET status = ?, retry_count = ?, next_retry_at = ?, error_message = ?
             WHERE id = ? AND status = 'processing'",
        )
        .bind(new_status)
        .bind(i64::from(next_retry_count))
        .bind(next_retry_at)
        .bind(error_message)
        .bind(task_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Returns aggregate counts of pending, processing, and failed tasks in `sync_queue`.
    pub async fn sync_queue_progress(&self) -> Result<SyncQueueProgressEvent, StorageError> {
        let (pending,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM sync_queue WHERE status = 'pending'")
                .fetch_one(&self.pool)
                .await?;
        let (processing,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM sync_queue WHERE status = 'processing'")
                .fetch_one(&self.pool)
                .await?;
        let (failed,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM sync_queue WHERE status = 'failed'")
                .fetch_one(&self.pool)
                .await?;

        Ok(SyncQueueProgressEvent {
            pending: usize::try_from(pending.max(0)).unwrap_or(0),
            processing: usize::try_from(processing.max(0)).unwrap_or(0),
            failed: usize::try_from(failed.max(0)).unwrap_or(0),
        })
    }

    /// Reads the globally preferred streaming provider (if set by the user).
    pub async fn get_preferred_provider(&self) -> Result<Option<ProviderId>, StorageError> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT value FROM app_settings WHERE key = 'preferred_provider'")
                .fetch_optional(&self.pool)
                .await?;
        let Some((raw,)) = row else {
            return Ok(None);
        };
        Ok(ProviderId::from_db_str(raw.trim()))
    }

    /// Persists (or clears when `None`) the globally preferred streaming provider.
    pub async fn set_preferred_provider(
        &self,
        provider: Option<ProviderId>,
    ) -> Result<(), StorageError> {
        if let Some(pid) = provider {
            sqlx::query(
                "INSERT INTO app_settings (key, value) VALUES ('preferred_provider', ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(pid.as_str())
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query("DELETE FROM app_settings WHERE key = 'preferred_provider'")
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Fetches canonical tracks by IDs in the exact caller-supplied order.
    pub async fn get_tracks_by_ids(
        &self,
        track_ids: &[String],
    ) -> Result<Vec<CanonicalTrack>, StorageError> {
        if track_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut rows: Vec<TrackRow> = Vec::with_capacity(track_ids.len());
        for chunk in track_ids.chunks(400) {
            let mut qb = sqlx::QueryBuilder::new(
                "SELECT id, isrc, title, artist_names, duration_ms, cover_url, is_liked FROM tracks WHERE id IN (",
            );
            let mut separated = qb.separated(", ");
            for id in chunk {
                separated.push_bind(id);
            }
            separated.push_unseparated(")");
            let mut part: Vec<TrackRow> = qb.build_query_as().fetch_all(&self.pool).await?;
            rows.append(&mut part);
        }
        let hydrated: HashMap<String, CanonicalTrack> = self
            .hydrate_tracks(rows)
            .await?
            .into_iter()
            .map(|t| (t.id.clone(), t))
            .collect();

        Ok(track_ids
            .iter()
            .filter_map(|id| hydrated.get(id).cloned())
            .collect())
    }

    async fn hydrate_tracks(
        &self,
        rows: Vec<TrackRow>,
    ) -> Result<Vec<CanonicalTrack>, StorageError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let mut source_rows: Vec<TrackSourceRow> = Vec::new();
        for chunk in rows.chunks(400) {
            let mut qb = sqlx::QueryBuilder::new(
                "SELECT track_id, provider, external_id, stream_quality, is_available FROM track_sources WHERE track_id IN (",
            );
            let mut separated = qb.separated(", ");
            for row in chunk {
                separated.push_bind(&row.id);
            }
            separated.push_unseparated(")");
            let mut part: Vec<TrackSourceRow> = qb.build_query_as().fetch_all(&self.pool).await?;
            source_rows.append(&mut part);
        }

        let mut sources_by_track: HashMap<String, Vec<TrackSourceInfo>> = HashMap::new();
        for src in source_rows {
            let provider = ProviderId::from_db_str(&src.provider).ok_or_else(|| {
                StorageError::InvalidData(format!("unknown provider `{}`", src.provider))
            })?;
            sources_by_track
                .entry(src.track_id)
                .or_default()
                .push(TrackSourceInfo {
                    provider,
                    external_id: src.external_id,
                    stream_quality: src.stream_quality,
                    is_available: src.is_available != 0,
                });
        }

        Ok(rows
            .into_iter()
            .map(|row| {
                let sources = sources_by_track.remove(&row.id).unwrap_or_default();
                CanonicalTrack {
                    id: row.id,
                    isrc: row.isrc,
                    title: row.title,
                    artist_names: row.artist_names,
                    duration_ms: u64::try_from(row.duration_ms.max(0)).unwrap_or(0),
                    cover_url: row.cover_url,
                    is_liked: row.is_liked != 0,
                    sources,
                }
            })
            .collect())
    }
}

impl TryFrom<AccountRow> for AccountDto {
    type Error = StorageError;

    fn try_from(row: AccountRow) -> Result<Self, Self::Error> {
        let provider = ProviderId::from_db_str(&row.provider).ok_or_else(|| {
            StorageError::InvalidData(format!("unknown provider `{}`", row.provider))
        })?;
        let status = AccountStatus::from_db_str(&row.status).ok_or_else(|| {
            StorageError::InvalidData(format!("unknown account status `{}`", row.status))
        })?;
        Ok(Self {
            id: row.id,
            provider,
            display_name: row.display_name,
            status,
            last_sync_at: row.last_sync_at,
        })
    }
}

fn parse_artist_sync_status(value: &str) -> Result<ArtistSyncStatus, StorageError> {
    match value {
        "synced" => Ok(ArtistSyncStatus::Synced),
        "pending" => Ok(ArtistSyncStatus::Pending),
        "not_found" => Ok(ArtistSyncStatus::NotFound),
        "needs_manual_link" => Ok(ArtistSyncStatus::NeedsManualLink),
        _ => Err(StorageError::InvalidData(format!(
            "unknown artist sync status `{value}`"
        ))),
    }
}

/// Converts arbitrary user search text into a safe FTS5 prefix query.
fn sanitize_fts5_query(raw: &str) -> Option<String> {
    let split_clean: String = raw
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let tokens: Vec<String> = split_clean
        .split_whitespace()
        .map(|tok| format!("\"{tok}\"*"))
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

async fn add_track_to_playlist_tx(
    tx: &mut Transaction<'_, Sqlite>,
    playlist_id: &str,
    candidate: &TrackCandidateDto,
    preferred_provider: ProviderId,
    now_unix: i64,
) -> Result<PlaylistItemDto, StorageError> {
    let clean_title = candidate.title.trim();
    if clean_title.is_empty() {
        return Err(StorageError::InvalidData(
            "track title must not be empty".to_owned(),
        ));
    }

    let primary_ext = ExternalTrack {
        provider: preferred_provider,
        external_id: candidate.external_id.clone(),
        isrc: normalize_isrc(candidate.isrc.as_deref()),
        title: clean_title.to_owned(),
        artist_names: candidate.artist_names.trim().to_owned(),
        duration_ms: candidate.duration_ms,
        cover_url: candidate.cover_url.clone(),
        stream_quality: candidate.stream_quality.clone(),
        is_liked: false,
    };

    let mut existing_tracks = load_existing_tracks_tx(tx).await?;
    let mut source_to_track = load_track_source_map_tx(tx).await?;

    let track_id = if let Some(ref explicit_id) = candidate.track_id {
        let found: Option<(String,)> = sqlx::query_as("SELECT id FROM tracks WHERE id = ?")
            .bind(explicit_id)
            .fetch_optional(&mut **tx)
            .await?;
        if let Some((existing_id,)) = found {
            insert_track_source_tx(
                tx,
                &existing_id,
                preferred_provider,
                &candidate.external_id,
                candidate.stream_quality.as_deref(),
                true,
                &mut source_to_track,
            )
            .await?;
            existing_id
        } else {
            upsert_external_track_tx(
                tx,
                &primary_ext,
                &mut existing_tracks,
                &mut source_to_track,
                now_unix,
            )
            .await?
        }
    } else {
        upsert_external_track_tx(
            tx,
            &primary_ext,
            &mut existing_tracks,
            &mut source_to_track,
            now_unix,
        )
        .await?
    };

    for extra in &candidate.extra_sources {
        insert_track_source_tx(
            tx,
            &track_id,
            extra.provider,
            &extra.external_id,
            extra.stream_quality.as_deref(),
            extra.is_available,
            &mut source_to_track,
        )
        .await?;
    }

    let (next_pos,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(MAX(position), -1) + 1 FROM playlist_items WHERE playlist_id = ?",
    )
    .bind(playlist_id)
    .fetch_one(&mut **tx)
    .await?;

    let item_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO playlist_items (id, playlist_id, track_id, preferred_provider, position, added_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&item_id)
    .bind(playlist_id)
    .bind(&track_id)
    .bind(preferred_provider.as_str())
    .bind(next_pos)
    .bind(now_unix)
    .execute(&mut **tx)
    .await?;

    sqlx::query("UPDATE playlists SET updated_at = ? WHERE id = ?")
        .bind(now_unix)
        .bind(playlist_id)
        .execute(&mut **tx)
        .await?;

    let row: TrackRow = sqlx::query_as(
        "SELECT id, isrc, title, artist_names, duration_ms, cover_url, is_liked
         FROM tracks WHERE id = ?",
    )
    .bind(&track_id)
    .fetch_one(&mut **tx)
    .await?;

    let source_rows: Vec<TrackSourceRow> = sqlx::query_as(
        "SELECT track_id, provider, external_id, stream_quality, is_available
         FROM track_sources WHERE track_id = ?",
    )
    .bind(&track_id)
    .fetch_all(&mut **tx)
    .await?;

    let mut sources = Vec::with_capacity(source_rows.len());
    for src in source_rows {
        let provider = ProviderId::from_db_str(&src.provider).ok_or_else(|| {
            StorageError::InvalidData(format!("unknown provider `{}`", src.provider))
        })?;
        sources.push(TrackSourceInfo {
            provider,
            external_id: src.external_id,
            stream_quality: src.stream_quality,
            is_available: src.is_available != 0,
        });
    }

    let track = CanonicalTrack {
        id: row.id,
        isrc: row.isrc,
        title: row.title,
        artist_names: row.artist_names,
        duration_ms: u64::try_from(row.duration_ms.max(0)).unwrap_or(0),
        cover_url: row.cover_url,
        is_liked: row.is_liked != 0,
        sources,
    };

    Ok(PlaylistItemDto {
        id: item_id,
        playlist_id: playlist_id.to_owned(),
        preferred_provider,
        position: u32::try_from(next_pos.max(0)).unwrap_or(0),
        added_at: now_unix,
        track,
    })
}

async fn load_existing_tracks_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<(String, ExternalTrack)>, StorageError> {
    let rows: Vec<TrackRow> = sqlx::query_as(
        "SELECT id, isrc, title, artist_names, duration_ms, cover_url, is_liked FROM tracks",
    )
    .fetch_all(&mut **tx)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let ext = ExternalTrack {
                provider: ProviderId::Yandex,
                external_id: row.id.clone(),
                isrc: row.isrc,
                title: row.title,
                artist_names: row.artist_names,
                duration_ms: u64::try_from(row.duration_ms.max(0)).unwrap_or(0),
                cover_url: row.cover_url,
                stream_quality: None,
                is_liked: row.is_liked != 0,
            };
            (row.id, ext)
        })
        .collect())
}

async fn load_track_source_map_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<HashMap<(String, String), String>, StorageError> {
    let rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT provider, external_id, track_id FROM track_sources")
            .fetch_all(&mut **tx)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(p, ext_id, tid)| ((p, ext_id), tid))
        .collect())
}

async fn insert_track_source_tx(
    tx: &mut Transaction<'_, Sqlite>,
    track_id: &str,
    provider: ProviderId,
    external_id: &str,
    stream_quality: Option<&str>,
    is_available: bool,
    source_to_track: &mut HashMap<(String, String), String>,
) -> Result<(), StorageError> {
    let key = (provider.as_str().to_owned(), external_id.to_owned());
    if source_to_track.contains_key(&key) {
        return Ok(());
    }
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT OR IGNORE INTO track_sources
         (id, track_id, provider, external_id, stream_quality, is_available)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(track_id)
    .bind(provider.as_str())
    .bind(external_id)
    .bind(stream_quality)
    .bind(i64::from(is_available))
    .execute(&mut **tx)
    .await?;
    source_to_track.insert(key, track_id.to_owned());
    Ok(())
}

async fn upsert_external_track_tx(
    tx: &mut Transaction<'_, Sqlite>,
    ext: &ExternalTrack,
    existing_tracks: &mut Vec<(String, ExternalTrack)>,
    source_to_track: &mut HashMap<(String, String), String>,
    now_unix: i64,
) -> Result<String, StorageError> {
    let key = (ext.provider.as_str().to_owned(), ext.external_id.clone());
    if let Some(existing_id) = source_to_track.get(&key) {
        return Ok(existing_id.clone());
    }

    if let Some((matched_id, matched_ext)) = existing_tracks
        .iter_mut()
        .find(|(_, cur)| tracks_match(cur, ext))
    {
        if let (None, Some(clean_isrc)) = (&matched_ext.isrc, normalize_isrc(ext.isrc.as_deref())) {
            sqlx::query("UPDATE tracks SET isrc = ? WHERE id = ? AND isrc IS NULL")
                .bind(&clean_isrc)
                .bind(&*matched_id)
                .execute(&mut **tx)
                .await?;
            matched_ext.isrc = Some(clean_isrc);
        }
        if let (None, Some(cover)) = (&matched_ext.cover_url, ext.cover_url.as_ref()) {
            sqlx::query("UPDATE tracks SET cover_url = ? WHERE id = ? AND cover_url IS NULL")
                .bind(cover)
                .bind(&*matched_id)
                .execute(&mut **tx)
                .await?;
            matched_ext.cover_url = Some(cover.clone());
        }
        insert_track_source_tx(
            tx,
            matched_id,
            ext.provider,
            &ext.external_id,
            ext.stream_quality.as_deref(),
            true,
            source_to_track,
        )
        .await?;
        return Ok(matched_id.clone());
    }

    let track_id = Uuid::new_v4().to_string();
    let norm_title = normalize_label(&ext.title);
    let clean_isrc = normalize_isrc(ext.isrc.as_deref());
    let dur_i64 = i64::try_from(ext.duration_ms).unwrap_or(i64::MAX);

    sqlx::query(
        "INSERT INTO tracks
         (id, isrc, title, normalized_title, artist_names, duration_ms, cover_url, is_liked, added_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&track_id)
    .bind(clean_isrc.as_deref())
    .bind(ext.title.trim())
    .bind(&norm_title)
    .bind(ext.artist_names.trim())
    .bind(dur_i64)
    .bind(ext.cover_url.as_deref())
    .bind(i64::from(ext.is_liked))
    .bind(now_unix)
    .execute(&mut **tx)
    .await?;

    insert_track_source_tx(
        tx,
        &track_id,
        ext.provider,
        &ext.external_id,
        ext.stream_quality.as_deref(),
        true,
        source_to_track,
    )
    .await?;

    let mut stored = ext.clone();
    stored.isrc = clean_isrc;
    existing_tracks.push((track_id.clone(), stored));
    Ok(track_id)
}

async fn load_existing_artists_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<Vec<(String, ExternalArtist)>, StorageError> {
    let rows: Vec<ArtistRow> = sqlx::query_as("SELECT id, name, avatar_url, is_liked FROM artists")
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let ext = ExternalArtist {
                provider: ProviderId::Yandex,
                external_id: row.id.clone(),
                name: row.name,
                avatar_url: row.avatar_url,
                sample_titles: Vec::new(),
            };
            (row.id, ext)
        })
        .collect())
}

async fn load_artist_source_map_tx(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<HashMap<(String, String), String>, StorageError> {
    let rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT provider, external_id, artist_id FROM artist_sources")
            .fetch_all(&mut **tx)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(p, ext_id, aid)| ((p, ext_id), aid))
        .collect())
}

async fn upsert_external_artist_tx(
    tx: &mut Transaction<'_, Sqlite>,
    ext: &ExternalArtist,
    existing_artists: &mut Vec<(String, ExternalArtist)>,
    source_to_artist: &mut HashMap<(String, String), String>,
) -> Result<String, StorageError> {
    let key = (ext.provider.as_str().to_owned(), ext.external_id.clone());
    if let Some(existing_id) = source_to_artist.get(&key) {
        sqlx::query("UPDATE artists SET is_liked = 1 WHERE id = ?")
            .bind(existing_id)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "UPDATE artist_sources SET is_liked_remote = 1, sync_status = 'synced'
             WHERE provider = ? AND external_id = ?",
        )
        .bind(ext.provider.as_str())
        .bind(&ext.external_id)
        .execute(&mut **tx)
        .await?;
        return Ok(existing_id.clone());
    }

    let artist_id = if let Some((matched_id, _)) = existing_artists
        .iter()
        .find(|(_, cur)| artists_match(cur, ext))
    {
        sqlx::query("UPDATE artists SET is_liked = 1 WHERE id = ?")
            .bind(matched_id)
            .execute(&mut **tx)
            .await?;
        matched_id.clone()
    } else {
        let new_id = Uuid::new_v4().to_string();
        let norm_name = normalize_label(&ext.name);
        sqlx::query(
            "INSERT INTO artists (id, name, normalized_name, avatar_url, is_liked)
             VALUES (?, ?, ?, ?, 1)",
        )
        .bind(&new_id)
        .bind(ext.name.trim())
        .bind(&norm_name)
        .bind(ext.avatar_url.as_deref())
        .execute(&mut **tx)
        .await?;
        existing_artists.push((new_id.clone(), ext.clone()));
        new_id
    };

    sqlx::query(
        "DELETE FROM artist_sources
         WHERE artist_id = ? AND provider = ?
           AND (external_id LIKE 'unlinked:%' OR external_id LIKE 'manual:%')",
    )
    .bind(&artist_id)
    .bind(ext.provider.as_str())
    .execute(&mut **tx)
    .await?;

    let src_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT OR IGNORE INTO artist_sources
         (id, artist_id, provider, external_id, is_liked_remote, sync_status)
         VALUES (?, ?, ?, ?, 1, 'synced')",
    )
    .bind(src_id)
    .bind(&artist_id)
    .bind(ext.provider.as_str())
    .bind(&ext.external_id)
    .execute(&mut **tx)
    .await?;
    source_to_artist.insert(key, artist_id.clone());
    Ok(artist_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migrations_and_foreign_keys_work_in_memory() {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory database should initialize");

        let fk_enabled: (i64,) = sqlx::query_as("PRAGMA foreign_keys")
            .fetch_one(db.pool())
            .await
            .expect("pragma query should succeed");
        assert_eq!(fk_enabled.0, 1);

        let playlists = db.list_playlists().await.expect("list_playlists works");
        assert!(playlists.is_empty());
    }

    #[tokio::test]
    async fn cascade_delete_and_source_deduplication() {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory db init");

        sqlx::query(
            "INSERT INTO tracks (id, isrc, title, normalized_title, artist_names, duration_ms, is_liked, added_at)
             VALUES ('t1', 'USRC17607839', 'Starlight', 'starlight', 'Muse', 240000, 1, 1700000000)",
        )
        .execute(db.pool())
        .await
        .expect("insert track");

        sqlx::query(
            "INSERT INTO track_sources (id, track_id, provider, external_id, stream_quality, is_available)
             VALUES ('ts1', 't1', 'spotify', 'sp-123', 'ogg_320', 1)",
        )
        .execute(db.pool())
        .await
        .expect("insert track source");

        // Duplicate (provider, external_id) must fail due to UNIQUE constraint.
        let dup = sqlx::query(
            "INSERT INTO track_sources (id, track_id, provider, external_id, stream_quality, is_available)
             VALUES ('ts2', 't1', 'spotify', 'sp-123', 'ogg_320', 1)",
        )
        .execute(db.pool())
        .await;
        assert!(dup.is_err(), "duplicate (provider, external_id) must fail");

        // Deleting track must cascade delete track_sources.
        sqlx::query("DELETE FROM tracks WHERE id = 't1'")
            .execute(db.pool())
            .await
            .expect("delete track");

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM track_sources")
            .fetch_one(db.pool())
            .await
            .expect("count track_sources");
        assert_eq!(count.0, 0);
    }

    #[tokio::test]
    async fn fts5_triggers_sync_insert_update_delete() {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory db init");

        sqlx::query(
            "INSERT INTO tracks (id, isrc, title, normalized_title, artist_names, duration_ms, is_liked, added_at)
             VALUES ('t1', NULL, 'Космический Полёт', 'космический полет', 'Земляне', 210000, 1, 1700000000)",
        )
        .execute(db.pool())
        .await
        .expect("insert cyrillic track");

        let hits = db
            .search_local_tracks("космич", 10)
            .await
            .expect("fts5 search should succeed");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Космический Полёт");

        sqlx::query("UPDATE tracks SET title = 'Галактика' WHERE id = 't1'")
            .execute(db.pool())
            .await
            .expect("update track");

        let old_hits = db
            .search_local_tracks("космич", 10)
            .await
            .expect("old term search");
        assert!(old_hits.is_empty());

        let new_hits = db
            .search_local_tracks("Галактика", 10)
            .await
            .expect("new term search");
        assert_eq!(new_hits.len(), 1);

        sqlx::query("DELETE FROM tracks WHERE id = 't1'")
            .execute(db.pool())
            .await
            .expect("delete track");

        let after_delete = db
            .search_local_tracks("Галактика", 10)
            .await
            .expect("post-delete search");
        assert!(after_delete.is_empty());
    }

    #[tokio::test]
    async fn account_upsert_status_and_delete() {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory db init");

        let created = db
            .upsert_account(
                "acc-1",
                ProviderId::Yandex,
                Some("CosmoListener"),
                AccountStatus::Active,
                None,
            )
            .await
            .expect("upsert account");
        assert_eq!(created.provider, ProviderId::Yandex);
        assert_eq!(created.status, AccountStatus::Active);

        db.update_account_status(ProviderId::Yandex, AccountStatus::Expired)
            .await
            .expect("update status");

        let accounts = db.list_accounts().await.expect("list accounts");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].status, AccountStatus::Expired);

        db.delete_account(ProviderId::Yandex)
            .await
            .expect("delete account");
        let after = db.list_accounts().await.expect("list after delete");
        assert!(after.is_empty());
    }

    #[tokio::test]
    async fn hybrid_playlist_crud_reorder_and_export_import() {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory db init");

        let playlist = db
            .create_playlist(
                "pl-1",
                "Космический микс",
                Some("VK + YT + Yandex"),
                1_700_000_000,
            )
            .await
            .expect("create playlist");

        let vk_track = TrackCandidateDto {
            track_id: None,
            isrc: None,
            title: "Трасса Е-95".to_owned(),
            artist_names: "Алиса".to_owned(),
            duration_ms: 215_000,
            cover_url: None,
            external_id: "123_456".to_owned(),
            stream_quality: Some("mp3_320".to_owned()),
            extra_sources: Vec::new(),
        };
        let yt_track = TrackCandidateDto {
            track_id: None,
            isrc: Some("USRC17607839".to_owned()),
            title: "Starlight".to_owned(),
            artist_names: "Muse".to_owned(),
            duration_ms: 240_000,
            cover_url: None,
            external_id: "yt-star".to_owned(),
            stream_quality: Some("opus_251".to_owned()),
            extra_sources: vec![TrackSourceInfo {
                provider: ProviderId::Yandex,
                external_id: "ym-star".to_owned(),
                stream_quality: Some("flac".to_owned()),
                is_available: true,
            }],
        };

        let item1 = db
            .add_track_to_playlist(&playlist.id, &vk_track, ProviderId::Vk, 1_700_000_010)
            .await
            .expect("add vk track");
        let item2 = db
            .add_track_to_playlist(&playlist.id, &yt_track, ProviderId::Ytmusic, 1_700_000_020)
            .await
            .expect("add yt track");
        assert_eq!(item1.position, 0);
        assert_eq!(item2.position, 1);
        assert_eq!(item2.track.sources.len(), 2);

        db.reorder_playlist_item(&playlist.id, &item2.id, 0, 1_700_000_030)
            .await
            .expect("reorder item");
        let reordered = db
            .list_playlist_items(&playlist.id)
            .await
            .expect("list items");
        assert_eq!(reordered[0].track.title, "Starlight");
        assert_eq!(reordered[0].preferred_provider, ProviderId::Ytmusic);
        assert_eq!(reordered[1].track.title, "Трасса Е-95");

        let exported_json = db
            .export_playlist_json(&playlist.id)
            .await
            .expect("export json");
        let imported = db
            .import_playlist_json(&exported_json, 1_700_000_040)
            .await
            .expect("import json");
        assert_eq!(imported.item_count, 2);

        let imported_items = db
            .list_playlist_items(&imported.id)
            .await
            .expect("list imported items");
        assert_eq!(imported_items[0].track.title, "Starlight");
        assert_eq!(imported_items[0].track.sources.len(), 2);

        db.remove_playlist_item(&playlist.id, &item2.id, 1_700_000_050)
            .await
            .expect("remove item");
        let after_remove = db
            .list_playlist_items(&playlist.id)
            .await
            .expect("after remove");
        assert_eq!(after_remove.len(), 1);
        assert_eq!(after_remove[0].position, 0);
    }

    #[tokio::test]
    async fn snapshot_import_deduplicates_tracks_and_artists() {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory db init");

        let tracks = vec![
            ExternalTrack {
                provider: ProviderId::Spotify,
                external_id: "sp-1".to_owned(),
                isrc: Some("USRC17607839".to_owned()),
                title: "Starlight (Remastered)".to_owned(),
                artist_names: "Muse".to_owned(),
                duration_ms: 240_000,
                cover_url: None,
                stream_quality: Some("ogg_320".to_owned()),
                is_liked: true,
            },
            ExternalTrack {
                provider: ProviderId::Yandex,
                external_id: "ym-1".to_owned(),
                isrc: Some("USRC17607839".to_owned()),
                title: "Starlight".to_owned(),
                artist_names: "Muse".to_owned(),
                duration_ms: 240_500,
                cover_url: Some("https://img.example.com/1.jpg".to_owned()),
                stream_quality: Some("flac".to_owned()),
                is_liked: true,
            },
        ];
        let artists = vec![
            ExternalArtist {
                provider: ProviderId::Spotify,
                external_id: "sp-muse".to_owned(),
                name: "Muse".to_owned(),
                avatar_url: None,
                sample_titles: vec![],
            },
            ExternalArtist {
                provider: ProviderId::Yandex,
                external_id: "ym-muse".to_owned(),
                name: "MUSE".to_owned(),
                avatar_url: None,
                sample_titles: vec![],
            },
        ];

        let (t_cnt, a_cnt) = db
            .upsert_external_library_snapshot(&tracks, &artists, 1_700_000_000)
            .await
            .expect("snapshot upsert");
        assert_eq!(t_cnt, 2);
        assert_eq!(a_cnt, 2);

        let liked = db.get_liked_tracks(10, 0).await.expect("liked tracks");
        assert_eq!(liked.len(), 1);
        assert_eq!(liked[0].sources.len(), 2);

        let db_artists = db.list_artists().await.expect("list artists");
        assert_eq!(db_artists.len(), 1);
        assert_eq!(db_artists[0].sources.len(), 2);

        let toggled = db
            .toggle_track_like(&liked[0].id, false)
            .await
            .expect("toggle like");
        assert!(!toggled.is_liked);
    }

    #[tokio::test]
    async fn stores_single_global_preferred_provider() {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory db init");

        assert_eq!(
            db.get_preferred_provider().await.expect("get empty pref"),
            None
        );

        db.set_preferred_provider(Some(ProviderId::Vk))
            .await
            .expect("set vk pref");
        assert_eq!(
            db.get_preferred_provider().await.expect("get vk pref"),
            Some(ProviderId::Vk)
        );

        db.set_preferred_provider(Some(ProviderId::Yandex))
            .await
            .expect("replace ym pref");
        assert_eq!(
            db.get_preferred_provider().await.expect("get ym pref"),
            Some(ProviderId::Yandex)
        );

        db.set_preferred_provider(None).await.expect("clear pref");
        assert_eq!(
            db.get_preferred_provider().await.expect("get cleared pref"),
            None
        );
    }
}
