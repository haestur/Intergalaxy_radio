-- FTS5 full-text search index for tracks and sync triggers.

CREATE VIRTUAL TABLE tracks_fts USING fts5(
    title,
    artist_names,
    content='tracks',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER tracks_ai AFTER INSERT ON tracks BEGIN
    INSERT INTO tracks_fts(rowid, title, artist_names)
    VALUES (new.rowid, new.title, new.artist_names);
END;

CREATE TRIGGER tracks_ad AFTER DELETE ON tracks BEGIN
    INSERT INTO tracks_fts(tracks_fts, rowid, title, artist_names)
    VALUES ('delete', old.rowid, old.title, old.artist_names);
END;

CREATE TRIGGER tracks_au AFTER UPDATE ON tracks BEGIN
    INSERT INTO tracks_fts(tracks_fts, rowid, title, artist_names)
    VALUES ('delete', old.rowid, old.title, old.artist_names);
    INSERT INTO tracks_fts(rowid, title, artist_names)
    VALUES (new.rowid, new.title, new.artist_names);
END;
