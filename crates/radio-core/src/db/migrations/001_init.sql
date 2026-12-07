-- Initial schema for Intergalactic Radio.
-- Connection-level PRAGMA foreign_keys = ON and WAL mode are configured via SqliteConnectOptions.

CREATE TABLE accounts (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL UNIQUE, -- 'spotify', 'apple', 'ytmusic', 'yandex', 'vk', 'soundcloud'
    display_name TEXT,
    status TEXT NOT NULL DEFAULT 'active', -- 'active', 'expired', 'disabled'
    last_sync_at INTEGER
);

CREATE TABLE tracks (
    id TEXT PRIMARY KEY,
    isrc TEXT,
    title TEXT NOT NULL,
    normalized_title TEXT NOT NULL,
    artist_names TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    cover_url TEXT,
    is_liked INTEGER NOT NULL DEFAULT 0,
    added_at INTEGER NOT NULL
);

CREATE INDEX idx_tracks_isrc ON tracks(isrc);
CREATE INDEX idx_tracks_norm_title ON tracks(normalized_title);

CREATE TABLE track_sources (
    id TEXT PRIMARY KEY,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    external_id TEXT NOT NULL,
    stream_quality TEXT,
    is_available INTEGER NOT NULL DEFAULT 1,
    UNIQUE(provider, external_id)
);

CREATE INDEX idx_track_sources_track_id ON track_sources(track_id);

CREATE TABLE artists (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    normalized_name TEXT NOT NULL,
    avatar_url TEXT,
    is_liked INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_artists_norm_name ON artists(normalized_name);

CREATE TABLE artist_sources (
    id TEXT PRIMARY KEY,
    artist_id TEXT NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    external_id TEXT NOT NULL,
    is_liked_remote INTEGER NOT NULL DEFAULT 0,
    sync_status TEXT NOT NULL DEFAULT 'synced', -- 'synced', 'pending', 'not_found', 'needs_manual_link'
    UNIQUE(provider, external_id)
);

CREATE TABLE playlists (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT,
    cover_url TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE playlist_items (
    id TEXT PRIMARY KEY,
    playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    preferred_provider TEXT NOT NULL,
    position INTEGER NOT NULL,
    added_at INTEGER NOT NULL
);

CREATE INDEX idx_playlist_items_playlist_pos ON playlist_items(playlist_id, position);

CREATE TABLE sync_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_type TEXT NOT NULL, -- 'like_artist', 'unlike_artist', 'like_track', 'unlike_track'
    entity_id TEXT NOT NULL,
    target_provider TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending', -- 'pending', 'processing', 'done', 'failed'
    retry_count INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    error_message TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX idx_sync_queue_status_retry ON sync_queue(status, next_retry_at);
