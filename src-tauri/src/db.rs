use rusqlite::Connection;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::error::AppError;

/// Shared database handle managed by Tauri. Cheap to clone.
#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

impl Db {
    pub fn new(conn: Connection) -> Self {
        Db(Arc::new(Mutex::new(conn)))
    }

    /// Runs `f` with exclusive access to the connection.
    pub fn with<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let mut guard = self
            .0
            .lock()
            .map_err(|_| AppError::Database("database lock was poisoned".into()))?;
        f(&mut guard)
    }
}

const SCHEMA_VERSION: i32 = 8;

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
    migrate(&conn)?;
    Ok(conn)
}

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 1 {
        conn.execute_batch(
            "
            CREATE TABLE artists (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                name        TEXT NOT NULL,
                name_key    TEXT NOT NULL UNIQUE,
                image_path  TEXT
            );

            CREATE TABLE albums (
                id           INTEGER PRIMARY KEY AUTOINCREMENT,
                title        TEXT NOT NULL,
                album_key    TEXT NOT NULL UNIQUE,
                artist_id    INTEGER REFERENCES artists(id) ON DELETE SET NULL,
                year         INTEGER,
                artwork_path TEXT
            );
            CREATE INDEX idx_albums_artist ON albums(artist_id);

            CREATE TABLE tracks (
                id           INTEGER PRIMARY KEY AUTOINCREMENT,
                title        TEXT NOT NULL,
                artist_id    INTEGER REFERENCES artists(id) ON DELETE SET NULL,
                album_id     INTEGER REFERENCES albums(id) ON DELETE SET NULL,
                track_number INTEGER,
                disc_number  INTEGER,
                duration_ms  INTEGER NOT NULL DEFAULT 0,
                year         INTEGER,
                genre        TEXT,
                source       TEXT NOT NULL DEFAULT 'local',
                source_ref   TEXT NOT NULL,
                artwork_path TEXT,
                added_at     INTEGER NOT NULL,
                UNIQUE(source, source_ref)
            );
            CREATE INDEX idx_tracks_artist ON tracks(artist_id);
            CREATE INDEX idx_tracks_album ON tracks(album_id, disc_number, track_number);

            CREATE TABLE playlists (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                name       TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE playlist_tracks (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                track_id    INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                position    INTEGER NOT NULL
            );
            CREATE INDEX idx_playlist_tracks_order ON playlist_tracks(playlist_id, position);

            CREATE TABLE liked_tracks (
                track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                liked_at INTEGER NOT NULL
            );
            ",
        )?;
    }
    if version < 2 {
        // Provider responses, so the catalog survives restarts and works offline.
        // Online catalog data never touches the local library tables.
        conn.execute_batch(
            "
            CREATE TABLE catalog_cache (
                key        TEXT PRIMARY KEY,
                payload    TEXT NOT NULL,
                fetched_at INTEGER NOT NULL
            );
            ",
        )?;
    }
    if version < 3 {
        // Earlier versions cached entries from a provider that only offered 30-second
        // previews. Cached catalog data is disposable, so start clean.
        conn.execute_batch("DELETE FROM catalog_cache;")?;
    }
    if version < 4 {
        // Provider credentials entered in Settings. Kept in the backend database, never
        // in the frontend bundle; environment variables take precedence over these.
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS provider_settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )?;
    }
    if version < 5 {
        // Persistent local audio cache index (Phase 1 foundation). Stores metadata only:
        // never direct/signed stream URLs, cookies, tokens, or credentials.
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS audio_cache_entries (
                id                INTEGER PRIMARY KEY AUTOINCREMENT,
                provider          TEXT NOT NULL,
                provider_track_id TEXT NOT NULL,
                canonical_id      TEXT,
                file_path         TEXT NOT NULL,
                file_size         INTEGER NOT NULL,
                container         TEXT,
                codec             TEXT,
                bitrate_kbps      INTEGER,
                duration_ms       INTEGER,
                content_hash      TEXT,
                state             TEXT NOT NULL,
                failure_reason    TEXT,
                created_at        INTEGER NOT NULL,
                updated_at        INTEGER NOT NULL,
                last_accessed_at  INTEGER,
                last_verified_at  INTEGER,
                pinned            INTEGER NOT NULL DEFAULT 0,
                UNIQUE(provider, provider_track_id)
            );
            CREATE INDEX IF NOT EXISTS idx_audio_cache_entries_state ON audio_cache_entries(state);
            CREATE INDEX IF NOT EXISTS idx_audio_cache_entries_last_accessed ON audio_cache_entries(last_accessed_at);
            CREATE INDEX IF NOT EXISTS idx_audio_cache_entries_pinned_state ON audio_cache_entries(pinned, state);
            ",
        )?;
    }
    if version < 6 {
        // Persistent ingestion job state (Phase 1 schema only, no worker/manager/downloads).
        // Metadata only: never direct/signed stream URLs, cookies, authorization headers, or tokens.
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS audio_ingest_jobs (
                id                INTEGER PRIMARY KEY AUTOINCREMENT,
                provider          TEXT NOT NULL,
                provider_track_id TEXT NOT NULL,
                state             TEXT NOT NULL,
                priority          INTEGER NOT NULL DEFAULT 0,
                attempt_count     INTEGER NOT NULL DEFAULT 0,
                next_retry_at     INTEGER,
                lease_owner       TEXT,
                lease_expires_at  INTEGER,
                partial_path      TEXT,
                failure_reason    TEXT,
                created_at        INTEGER NOT NULL,
                updated_at        INTEGER NOT NULL,
                UNIQUE(provider, provider_track_id)
            );
            CREATE INDEX IF NOT EXISTS idx_audio_ingest_jobs_state_priority_retry
                ON audio_ingest_jobs(state, priority, next_retry_at);
            CREATE INDEX IF NOT EXISTS idx_audio_ingest_jobs_lease
                ON audio_ingest_jobs(lease_expires_at);
            CREATE INDEX IF NOT EXISTS idx_audio_ingest_jobs_updated
                ON audio_ingest_jobs(updated_at);
            ",
        )?;
    }
    if version < 7 {
        // Durable lossless metadata response snapshots (Phase 5.3 foundation).
        // Compatibility layer: catalog_cache remains intact and authoritative-until-cutover.
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS metadata_cache_snapshots (
                cache_key               TEXT PRIMARY KEY NOT NULL,
                namespace               TEXT NOT NULL,
                provider                TEXT,
                entity_id               TEXT,
                payload_json            TEXT NOT NULL,
                fetched_at              INTEGER NOT NULL,
                snapshot_schema_version INTEGER NOT NULL DEFAULT 1,
                updated_at              INTEGER NOT NULL,
                backfill_source         TEXT,
                CHECK (length(cache_key) > 0),
                CHECK (length(namespace) > 0),
                CHECK (fetched_at >= 0),
                CHECK (updated_at >= 0),
                CHECK (snapshot_schema_version >= 1)
            );

            CREATE INDEX IF NOT EXISTS idx_metadata_cache_snapshots_namespace_fetched
                ON metadata_cache_snapshots(namespace, fetched_at);

            CREATE INDEX IF NOT EXISTS idx_metadata_cache_snapshots_provider_entity
                ON metadata_cache_snapshots(provider, entity_id)
                WHERE provider IS NOT NULL AND entity_id IS NOT NULL;

            CREATE INDEX IF NOT EXISTS idx_metadata_cache_snapshots_fetched
                ON metadata_cache_snapshots(fetched_at);
            ",
        )?;
    }
    if version < 8 {
        // Durable content-addressed artwork cache (Phase 5.4).
        // Fully separate from the Audio Cache. Stores hash-verified catalog artwork
        // blobs and provider/entity-to-blob mappings. No physical file deletion here.
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS artwork_blobs (
                content_hash   TEXT PRIMARY KEY NOT NULL,
                content_size   INTEGER NOT NULL,
                mime_type      TEXT,
                file_path      TEXT NOT NULL UNIQUE,
                blob_state     TEXT NOT NULL,
                created_at     INTEGER NOT NULL,
                updated_at     INTEGER NOT NULL,
                CHECK (length(content_hash) = 64),
                CHECK (content_size >= 0),
                CHECK (blob_state IN ('ready','quarantined','deleting'))
            );

            CREATE TABLE IF NOT EXISTS artwork_entries (
                entry_id        INTEGER PRIMARY KEY AUTOINCREMENT,
                cache_key       TEXT UNIQUE NOT NULL,
                provider        TEXT NOT NULL,
                entity_type     TEXT NOT NULL,
                entity_id       TEXT NOT NULL,
                source_url      TEXT,
                blob_id         TEXT REFERENCES artwork_blobs(content_hash) ON DELETE RESTRICT,
                entry_state     TEXT NOT NULL,
                ref_count       INTEGER NOT NULL DEFAULT 0,
                pinned          INTEGER NOT NULL DEFAULT 0,
                created_at      INTEGER NOT NULL,
                updated_at      INTEGER NOT NULL,
                last_accessed_at INTEGER,
                CHECK (length(cache_key) > 0),
                CHECK (length(provider) > 0),
                CHECK (length(entity_type) > 0),
                CHECK (length(entity_id) > 0),
                CHECK (entry_state IN ('partial','ready','failed','quarantined')),
                CHECK (ref_count >= 0),
                CHECK (
                    (entry_state = 'ready' AND blob_id IS NOT NULL) OR
                    (entry_state IN ('partial','failed') AND blob_id IS NULL) OR
                    (entry_state = 'quarantined')
                )
            );

            CREATE INDEX IF NOT EXISTS idx_artwork_blobs_state ON artwork_blobs(blob_state);
            CREATE INDEX IF NOT EXISTS idx_artwork_entries_provider_entity
                ON artwork_entries(provider, entity_type, entity_id);
            CREATE INDEX IF NOT EXISTS idx_artwork_entries_blob_id ON artwork_entries(blob_id);
            CREATE INDEX IF NOT EXISTS idx_artwork_entries_state ON artwork_entries(entry_state);
            CREATE INDEX IF NOT EXISTS idx_artwork_entries_last_accessed
                ON artwork_entries(last_accessed_at);

            -- Cross-table state consistency: a ready entry must reference a ready blob;
            -- a quarantined entry must never reference a ready blob.
            -- SQLite does not allow INSERT OR UPDATE in a single trigger event, so two triggers.
            CREATE TRIGGER IF NOT EXISTS trg_entry_blob_state_consistent_insert
            BEFORE INSERT ON artwork_entries
            FOR EACH ROW
            WHEN NEW.blob_id IS NOT NULL
            BEGIN
                SELECT CASE
                    WHEN NEW.entry_state = 'ready' THEN
                        CASE WHEN (SELECT blob_state FROM artwork_blobs WHERE content_hash = NEW.blob_id) = 'ready'
                             THEN 1 ELSE RAISE(ABORT, 'ready entry must reference a ready blob') END
                    WHEN NEW.entry_state = 'quarantined' THEN
                        CASE WHEN (SELECT blob_state FROM artwork_blobs WHERE content_hash = NEW.blob_id) <> 'ready'
                             THEN 1 ELSE RAISE(ABORT, 'quarantined entry must not reference a ready blob') END
                    ELSE 1
                END;
            END;

            CREATE TRIGGER IF NOT EXISTS trg_entry_blob_state_consistent_update
            BEFORE UPDATE OF entry_state, blob_id ON artwork_entries
            FOR EACH ROW
            WHEN NEW.blob_id IS NOT NULL
            BEGIN
                SELECT CASE
                    WHEN NEW.entry_state = 'ready' THEN
                        CASE WHEN (SELECT blob_state FROM artwork_blobs WHERE content_hash = NEW.blob_id) = 'ready'
                             THEN 1 ELSE RAISE(ABORT, 'ready entry must reference a ready blob') END
                    WHEN NEW.entry_state = 'quarantined' THEN
                        CASE WHEN (SELECT blob_state FROM artwork_blobs WHERE content_hash = NEW.blob_id) <> 'ready'
                             THEN 1 ELSE RAISE(ABORT, 'quarantined entry must not reference a ready blob') END
                    ELSE 1
                END;
            END;

            -- A blob cannot transition to quarantined or deleting while ready entries reference it.
            CREATE TRIGGER IF NOT EXISTS trg_blob_state_change_blocks_ready_entries
            BEFORE UPDATE OF blob_state ON artwork_blobs
            FOR EACH ROW
            WHEN NEW.blob_state IN ('quarantined','deleting')
            BEGIN
                SELECT CASE WHEN (
                    SELECT COUNT(*) FROM artwork_entries
                    WHERE blob_id = NEW.content_hash AND entry_state = 'ready'
                ) = 0 THEN 1 ELSE RAISE(ABORT, 'cannot change blob state while ready entries reference it') END;
            END;
            ",
        )?;
    }
    conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::migrate;
    use rusqlite::Connection;

    fn v6_like_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        // Simulate a v6 schema state including populated legacy catalog cache and unrelated data.
        conn.execute_batch(
            "
            PRAGMA user_version = 6;
            CREATE TABLE artists (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, name_key TEXT NOT NULL UNIQUE, image_path TEXT);
            CREATE TABLE albums (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, album_key TEXT NOT NULL UNIQUE, artist_id INTEGER, year INTEGER, artwork_path TEXT);
            CREATE TABLE tracks (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, artist_id INTEGER, album_id INTEGER, track_number INTEGER, disc_number INTEGER, duration_ms INTEGER NOT NULL DEFAULT 0, year INTEGER, genre TEXT, source TEXT NOT NULL DEFAULT 'local', source_ref TEXT NOT NULL, artwork_path TEXT, added_at INTEGER NOT NULL, UNIQUE(source, source_ref));
            CREATE TABLE playlists (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
            CREATE TABLE playlist_tracks (id INTEGER PRIMARY KEY AUTOINCREMENT, playlist_id INTEGER NOT NULL, track_id INTEGER NOT NULL, position INTEGER NOT NULL);
            CREATE TABLE liked_tracks (track_id INTEGER PRIMARY KEY, liked_at INTEGER NOT NULL);
            CREATE TABLE catalog_cache (key TEXT PRIMARY KEY, payload TEXT NOT NULL, fetched_at INTEGER NOT NULL);
            CREATE TABLE provider_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE audio_cache_entries (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                provider TEXT NOT NULL,
                provider_track_id TEXT NOT NULL,
                canonical_id TEXT,
                file_path TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                container TEXT,
                codec TEXT,
                bitrate_kbps INTEGER,
                duration_ms INTEGER,
                content_hash TEXT,
                state TEXT NOT NULL,
                failure_reason TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                last_accessed_at INTEGER,
                last_verified_at INTEGER,
                pinned INTEGER NOT NULL DEFAULT 0,
                UNIQUE(provider, provider_track_id)
            );
            CREATE TABLE audio_ingest_jobs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                provider TEXT NOT NULL,
                provider_track_id TEXT NOT NULL,
                state TEXT NOT NULL,
                priority INTEGER NOT NULL DEFAULT 0,
                attempt_count INTEGER NOT NULL DEFAULT 0,
                next_retry_at INTEGER,
                lease_owner TEXT,
                lease_expires_at INTEGER,
                partial_path TEXT,
                failure_reason TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                UNIQUE(provider, provider_track_id)
            );
            INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('home', '{\"legacy\":true}', 123);
            INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('v3:album:youtubemusic:abc', '{\"album\":1}', 456);
            INSERT INTO provider_settings (key, value) VALUES ('keep', 'yes');
            INSERT INTO audio_cache_entries (provider, provider_track_id, file_path, file_size, state, created_at, updated_at)
                VALUES ('mock', 't1', 'x', 1, 'ready', 1, 1);
            INSERT INTO audio_ingest_jobs (provider, provider_track_id, state, created_at, updated_at)
                VALUES ('mock', 't1', 'queued', 1, 1);
            ",
        )
        .unwrap();
        conn
    }

    fn object_exists(conn: &Connection, kind: &str, name: &str) -> bool {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = ?1 AND name = ?2)",
            [kind, name],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    }

    #[test]
    fn migration_from_v6_creates_metadata_snapshot_store_and_preserves_data() {
        let conn = v6_like_db();
        migrate(&conn).unwrap();

        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 8);
        assert!(object_exists(&conn, "table", "metadata_cache_snapshots"));
        assert!(object_exists(
            &conn,
            "index",
            "idx_metadata_cache_snapshots_namespace_fetched"
        ));
        assert!(object_exists(
            &conn,
            "index",
            "idx_metadata_cache_snapshots_provider_entity"
        ));
        assert!(object_exists(
            &conn,
            "index",
            "idx_metadata_cache_snapshots_fetched"
        ));
        assert!(object_exists(&conn, "table", "artwork_blobs"));
        assert!(object_exists(&conn, "table", "artwork_entries"));
        assert!(object_exists(&conn, "index", "idx_artwork_blobs_state"));
        assert!(object_exists(
            &conn,
            "index",
            "idx_artwork_entries_provider_entity"
        ));
        assert!(object_exists(
            &conn,
            "trigger",
            "trg_entry_blob_state_consistent_insert"
        ));
        assert!(object_exists(
            &conn,
            "trigger",
            "trg_entry_blob_state_consistent_update"
        ));
        assert!(object_exists(
            &conn,
            "trigger",
            "trg_blob_state_change_blocks_ready_entries"
        ));

        let legacy_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM catalog_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            legacy_rows, 2,
            "legacy catalog_cache rows must be preserved"
        );
        let keep: String = conn
            .query_row(
                "SELECT value FROM provider_settings WHERE key = 'keep'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(keep, "yes");
        let audio_entries: i64 = conn
            .query_row("SELECT COUNT(*) FROM audio_cache_entries", [], |r| r.get(0))
            .unwrap();
        let ingest_jobs: i64 = conn
            .query_row("SELECT COUNT(*) FROM audio_ingest_jobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(audio_entries, 1);
        assert_eq!(ingest_jobs, 1);
    }

    #[test]
    fn migration_v7_to_v8_preserves_v7_data_and_adds_artwork_tables() {
        let conn = Connection::open_in_memory().unwrap();
        // Simulate a v7 schema state including populated metadata snapshots.
        conn.execute_batch(
            "
            PRAGMA user_version = 7;
            CREATE TABLE artists (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, name_key TEXT NOT NULL UNIQUE, image_path TEXT);
            CREATE TABLE catalog_cache (key TEXT PRIMARY KEY, payload TEXT NOT NULL, fetched_at INTEGER NOT NULL);
            CREATE TABLE metadata_cache_snapshots (
                cache_key               TEXT PRIMARY KEY NOT NULL,
                namespace               TEXT NOT NULL,
                provider                TEXT,
                entity_id               TEXT,
                payload_json            TEXT NOT NULL,
                fetched_at              INTEGER NOT NULL,
                snapshot_schema_version INTEGER NOT NULL DEFAULT 1,
                updated_at              INTEGER NOT NULL,
                backfill_source         TEXT,
                CHECK (length(cache_key) > 0),
                CHECK (length(namespace) > 0),
                CHECK (fetched_at >= 0),
                CHECK (updated_at >= 0),
                CHECK (snapshot_schema_version >= 1)
            );
            INSERT INTO catalog_cache (key, payload, fetched_at) VALUES ('home', '{\"legacy\":true}', 123);
            INSERT INTO metadata_cache_snapshots
                (cache_key, namespace, provider, entity_id, payload_json, fetched_at, snapshot_schema_version, updated_at)
            VALUES ('search:rock', 'search', 'youtubemusic', 'e1', '{\"tracks\":[]}', 789, 1, 789);
            ",
        )
        .unwrap();
        migrate(&conn).unwrap();

        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 8);
        // v7 data preserved.
        let legacy_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM catalog_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(legacy_rows, 1);
        let snap_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM metadata_cache_snapshots", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(snap_rows, 1);
        // v8 tables added.
        assert!(object_exists(&conn, "table", "artwork_blobs"));
        assert!(object_exists(&conn, "table", "artwork_entries"));
    }

    #[test]
    fn migration_v8_is_idempotent() {
        let conn = v6_like_db();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();

        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 8);
        assert!(object_exists(&conn, "table", "metadata_cache_snapshots"));
        assert!(object_exists(&conn, "table", "artwork_blobs"));
        assert!(object_exists(&conn, "table", "artwork_entries"));
        let legacy_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM catalog_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(legacy_rows, 2);
    }
}
