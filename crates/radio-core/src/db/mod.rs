//! SQLite database pool, migrations, and core repository operations.

use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{FromRow, SqlitePool};

use crate::error::StorageError;
use crate::models::{
    AccountDto, AccountStatus, ArtistSourceInfo, ArtistSyncStatus, CanonicalArtist, CanonicalTrack,
    PlaylistDto, ProviderId, TrackSourceInfo,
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

impl Database {
    /// Opens or creates a file-backed SQLite database with WAL mode and foreign keys enabled,
    /// then applies pending migrations.
    pub async fn connect(path: &Path) -> Result<Self, StorageError> {
        let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))
            .map_err(StorageError::Database)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await?;

        MIGRATOR.run(&pool).await?;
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

    async fn hydrate_tracks(
        &self,
        rows: Vec<TrackRow>,
    ) -> Result<Vec<CanonicalTrack>, StorageError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let source_rows: Vec<TrackSourceRow> = sqlx::query_as(
            "SELECT track_id, provider, external_id, stream_quality, is_available FROM track_sources",
        )
        .fetch_all(&self.pool)
        .await?;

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
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|part| {
            let cleaned: String = part
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if cleaned.is_empty() {
                None
            } else {
                Some(format!("\"{cleaned}\"*"))
            }
        })
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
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
}
