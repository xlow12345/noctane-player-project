//! All SQL for reading and writing the library. SQLite is the source of truth.

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};

use crate::error::AppResult;
use crate::models::*;

const TRACK_COLUMNS: &str = "t.id, t.title, t.artist_id, ar.name, t.album_id, al.title, \
    t.track_number, t.disc_number, t.duration_ms, COALESCE(t.year, al.year), t.genre, \
    t.source, t.source_ref, COALESCE(t.artwork_path, al.artwork_path), t.added_at, \
    (lk.track_id IS NOT NULL)";

const TRACK_JOINS: &str = "LEFT JOIN artists ar ON ar.id = t.artist_id \
    LEFT JOIN albums al ON al.id = t.album_id \
    LEFT JOIN liked_tracks lk ON lk.track_id = t.id";

/// Order used wherever tracks belong to an album: disc, track number, then title.
const ALBUM_ORDER: &str = "COALESCE(t.disc_number, 1), t.track_number IS NULL, \
    t.track_number, t.title COLLATE NOCASE, t.id";

fn map_track(row: &Row) -> rusqlite::Result<Track> {
    let source: String = row.get(11)?;
    let source_ref: String = row.get(12)?;
    let file_path = (source == "local").then(|| source_ref.clone());
    Ok(Track {
        id: row.get(0)?,
        title: row.get(1)?,
        artist_id: row.get(2)?,
        artist_name: row.get(3)?,
        album_id: row.get(4)?,
        album_title: row.get(5)?,
        track_number: row.get(6)?,
        disc_number: row.get(7)?,
        duration_ms: row.get(8)?,
        year: row.get(9)?,
        genre: row.get(10)?,
        source,
        source_ref,
        file_path,
        artwork_path: row.get(13)?,
        added_at: row.get(14)?,
        liked: row.get(15)?,
    })
}

fn query_tracks(
    conn: &Connection,
    where_clause: &str,
    order: &str,
    args: &[&dyn rusqlite::ToSql],
) -> AppResult<Vec<Track>> {
    let sql = format!(
        "SELECT {TRACK_COLUMNS} FROM tracks t {TRACK_JOINS} {where_clause} ORDER BY {order}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(args, map_track)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

// ---------------------------------------------------------------- tracks

pub fn get_all_tracks(conn: &Connection) -> AppResult<Vec<Track>> {
    query_tracks(conn, "", "t.title COLLATE NOCASE, t.id", &[])
}

/// Returns all local track file paths (source_ref where source = 'local').
pub fn get_local_track_paths(conn: &Connection) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare("SELECT source_ref FROM tracks WHERE source = 'local'")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut paths = Vec::new();
    for row in rows {
        paths.push(row?);
    }
    Ok(paths)
}

pub fn get_tracks_by_artist(conn: &Connection, artist_id: i64) -> AppResult<Vec<Track>> {
    query_tracks(
        conn,
        "WHERE t.artist_id = ?1",
        &format!("al.year IS NULL, al.year, al.title COLLATE NOCASE, al.id, {ALBUM_ORDER}"),
        &[&artist_id],
    )
}

pub fn get_tracks_by_album(conn: &Connection, album_id: i64) -> AppResult<Vec<Track>> {
    query_tracks(conn, "WHERE t.album_id = ?1", ALBUM_ORDER, &[&album_id])
}

pub fn get_liked_tracks(conn: &Connection) -> AppResult<Vec<Track>> {
    query_tracks(
        conn,
        "WHERE lk.track_id IS NOT NULL",
        "lk.liked_at DESC, t.id DESC",
        &[],
    )
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Every whitespace-separated word must match the title, artist or album.
pub fn search_tracks(conn: &Connection, query: &str, limit: u32) -> AppResult<Vec<Track>> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| format!("%{}%", escape_like(t)))
        .collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }

    let clauses: Vec<String> = (1..=terms.len())
        .map(|i| {
            format!(
                "(t.title LIKE ?{i} ESCAPE '\\' OR ar.name LIKE ?{i} ESCAPE '\\' \
                 OR al.title LIKE ?{i} ESCAPE '\\')"
            )
        })
        .collect();
    let sql = format!(
        "SELECT {TRACK_COLUMNS} FROM tracks t {TRACK_JOINS} WHERE {} \
         ORDER BY t.title COLLATE NOCASE, t.id LIMIT {limit}",
        clauses.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(terms.iter()), map_track)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

// --------------------------------------------------------------- artists

const ARTIST_SELECT: &str = "SELECT ar.id, ar.name, \
    COALESCE(ar.image_path, \
        (SELECT a2.artwork_path FROM albums a2 \
         WHERE a2.artist_id = ar.id AND a2.artwork_path IS NOT NULL \
         ORDER BY a2.year DESC, a2.id LIMIT 1), \
        (SELECT t2.artwork_path FROM tracks t2 \
         WHERE t2.artist_id = ar.id AND t2.artwork_path IS NOT NULL \
         ORDER BY t2.id LIMIT 1)), \
    (SELECT COUNT(*) FROM albums a3 WHERE a3.artist_id = ar.id), \
    (SELECT COUNT(*) FROM tracks t3 WHERE t3.artist_id = ar.id) \
    FROM artists ar";

fn map_artist(row: &Row) -> rusqlite::Result<Artist> {
    Ok(Artist {
        id: row.get(0)?,
        name: row.get(1)?,
        image_path: row.get(2)?,
        album_count: row.get(3)?,
        track_count: row.get(4)?,
    })
}

pub fn get_all_artists(conn: &Connection) -> AppResult<Vec<Artist>> {
    let sql = format!("{ARTIST_SELECT} ORDER BY ar.name COLLATE NOCASE, ar.id");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], map_artist)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn get_artist(conn: &Connection, id: i64) -> AppResult<Option<Artist>> {
    let sql = format!("{ARTIST_SELECT} WHERE ar.id = ?1");
    Ok(conn.query_row(&sql, [id], map_artist).optional()?)
}

// ---------------------------------------------------------------- albums

const ALBUM_SELECT: &str = "SELECT al.id, al.title, al.artist_id, ar.name, al.year, \
    al.artwork_path, COUNT(t.id), COALESCE(SUM(t.duration_ms), 0) \
    FROM albums al \
    LEFT JOIN artists ar ON ar.id = al.artist_id \
    LEFT JOIN tracks t ON t.album_id = al.id";

fn map_album(row: &Row) -> rusqlite::Result<Album> {
    Ok(Album {
        id: row.get(0)?,
        title: row.get(1)?,
        artist_id: row.get(2)?,
        artist_name: row.get(3)?,
        year: row.get(4)?,
        artwork_path: row.get(5)?,
        track_count: row.get(6)?,
        duration_ms: row.get(7)?,
    })
}

fn query_albums(
    conn: &Connection,
    where_clause: &str,
    args: &[&dyn rusqlite::ToSql],
) -> AppResult<Vec<Album>> {
    let sql = format!(
        "{ALBUM_SELECT} {where_clause} GROUP BY al.id \
         ORDER BY al.year IS NULL, al.year, al.title COLLATE NOCASE, al.id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(args, map_album)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn get_all_albums(conn: &Connection) -> AppResult<Vec<Album>> {
    query_albums(conn, "", &[])
}

pub fn get_albums_by_artist(conn: &Connection, artist_id: i64) -> AppResult<Vec<Album>> {
    query_albums(conn, "WHERE al.artist_id = ?1", &[&artist_id])
}

pub fn get_album(conn: &Connection, id: i64) -> AppResult<Option<Album>> {
    Ok(query_albums(conn, "WHERE al.id = ?1", &[&id])?
        .into_iter()
        .next())
}

// ------------------------------------------------------------- playlists

fn map_playlist(row: &Row) -> rusqlite::Result<Playlist> {
    Ok(Playlist {
        id: row.get(0)?,
        name: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        track_count: row.get(4)?,
        duration_ms: row.get(5)?,
    })
}

const PLAYLIST_SELECT: &str = "SELECT p.id, p.name, p.created_at, p.updated_at, \
    COUNT(pt.id), COALESCE(SUM(t.duration_ms), 0) \
    FROM playlists p \
    LEFT JOIN playlist_tracks pt ON pt.playlist_id = p.id \
    LEFT JOIN tracks t ON t.id = pt.track_id";

pub fn get_playlists(conn: &Connection) -> AppResult<Vec<Playlist>> {
    let sql = format!("{PLAYLIST_SELECT} GROUP BY p.id ORDER BY p.updated_at DESC, p.id DESC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], map_playlist)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn get_playlist(conn: &Connection, id: i64) -> AppResult<Option<PlaylistDetail>> {
    let sql = format!("{PLAYLIST_SELECT} WHERE p.id = ?1 GROUP BY p.id");
    let Some(playlist) = conn.query_row(&sql, [id], map_playlist).optional()? else {
        return Ok(None);
    };

    let sql = format!(
        "SELECT {TRACK_COLUMNS}, pt.id, pt.position \
         FROM playlist_tracks pt JOIN tracks t ON t.id = pt.track_id {TRACK_JOINS} \
         WHERE pt.playlist_id = ?1 ORDER BY pt.position, pt.id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let entries = stmt
        .query_map([id], |row| {
            Ok(PlaylistEntry {
                track: map_track(row)?,
                entry_id: row.get(16)?,
                position: row.get(17)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    Ok(Some(PlaylistDetail { playlist, entries }))
}

// --------------------------------------------------------------- import

/// Lowercased, trimmed, whitespace-collapsed form used to detect duplicates.
pub fn normalize_key(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn clean(s: Option<&str>) -> Option<String> {
    s.map(|v| v.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|v| !v.is_empty())
}

fn get_or_create_artist(conn: &Connection, name: &str) -> AppResult<i64> {
    let key = normalize_key(name);
    conn.execute(
        "INSERT INTO artists (name, name_key) VALUES (?1, ?2) ON CONFLICT(name_key) DO NOTHING",
        params![name, key],
    )?;
    Ok(
        conn.query_row("SELECT id FROM artists WHERE name_key = ?1", [key], |r| {
            r.get(0)
        })?,
    )
}

fn get_or_create_album(
    conn: &Connection,
    title: &str,
    artist_id: Option<i64>,
    artist_key: &str,
    year: Option<i32>,
    artwork: Option<&str>,
) -> AppResult<i64> {
    // Same title by different artists is a different album.
    let key = format!("{}\u{1}{}", normalize_key(title), artist_key);
    conn.execute(
        "INSERT INTO albums (title, album_key, artist_id) VALUES (?1, ?2, ?3) \
         ON CONFLICT(album_key) DO NOTHING",
        params![title, key, artist_id],
    )?;
    let id: i64 = conn.query_row("SELECT id FROM albums WHERE album_key = ?1", [&key], |r| {
        r.get(0)
    })?;
    // Fill in details later tracks know about, never overwrite existing ones.
    conn.execute(
        "UPDATE albums SET year = COALESCE(year, ?1), \
         artwork_path = COALESCE(artwork_path, ?2), \
         artist_id = COALESCE(artist_id, ?3) WHERE id = ?4",
        params![year, artwork, artist_id, id],
    )?;
    Ok(id)
}

pub fn track_exists(conn: &Connection, source: &str, source_ref: &str) -> AppResult<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM tracks WHERE source = ?1 AND source_ref = ?2",
            params![source, source_ref],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Inserts a track, creating its artist and album when needed.
/// Returns `false` (and changes nothing) if the track is already in the library.
pub fn insert_track(conn: &Connection, new: &NewTrack) -> AppResult<bool> {
    if track_exists(conn, &new.source, &new.source_ref)? {
        return Ok(false);
    }

    let artist = clean(new.artist.as_deref());
    let artist_id = artist
        .as_deref()
        .map(|n| get_or_create_artist(conn, n))
        .transpose()?;

    let album_artist = clean(new.album_artist.as_deref()).or_else(|| artist.clone());
    let album_artist_id = match (&album_artist, &artist, artist_id) {
        (Some(a), Some(t), Some(id)) if normalize_key(a) == normalize_key(t) => Some(id),
        (Some(a), _, _) => Some(get_or_create_artist(conn, a)?),
        _ => None,
    };
    let album_artist_key = album_artist
        .as_deref()
        .map(normalize_key)
        .unwrap_or_default();

    let album_id = match clean(new.album.as_deref()) {
        Some(title) => Some(get_or_create_album(
            conn,
            &title,
            album_artist_id,
            &album_artist_key,
            new.year,
            new.artwork_path.as_deref(),
        )?),
        None => None,
    };

    let title = clean(Some(&new.title)).unwrap_or_else(|| "Unknown Title".to_string());
    let added_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    conn.execute(
        "INSERT INTO tracks (title, artist_id, album_id, track_number, disc_number, \
         duration_ms, year, genre, source, source_ref, artwork_path, added_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            title,
            artist_id,
            album_id,
            new.track_number,
            new.disc_number,
            new.duration_ms,
            new.year,
            clean(new.genre.as_deref()),
            new.source,
            new.source_ref,
            new.artwork_path,
            added_at
        ],
    )?;
    Ok(true)
}

/// Every local source reference already stored, used to skip known files cheaply.
pub fn local_source_refs(conn: &Connection) -> AppResult<std::collections::HashSet<String>> {
    let mut stmt = conn.prepare("SELECT source_ref FROM tracks WHERE source = 'local'")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrate(&conn).unwrap();
        conn
    }

    fn track(
        path: &str,
        title: &str,
        artist: Option<&str>,
        album: Option<&str>,
        no: Option<u32>,
    ) -> NewTrack {
        NewTrack {
            title: title.into(),
            artist: artist.map(Into::into),
            album: album.map(Into::into),
            track_number: no,
            duration_ms: 1000,
            source: "local".into(),
            source_ref: path.into(),
            ..Default::default()
        }
    }

    #[test]
    fn importing_same_file_twice_does_not_duplicate() {
        let c = db();
        let t = track("C:/a.mp3", "A", Some("X"), Some("Y"), Some(1));
        assert!(insert_track(&c, &t).unwrap());
        assert!(!insert_track(&c, &t).unwrap());
        assert_eq!(get_all_tracks(&c).unwrap().len(), 1);
    }

    #[test]
    fn artists_and_albums_are_shared_case_insensitively() {
        let c = db();
        insert_track(
            &c,
            &track("1", "One", Some("Daft Punk"), Some("Discovery"), Some(1)),
        )
        .unwrap();
        insert_track(
            &c,
            &track(
                "2",
                "Two",
                Some("  daft   punk "),
                Some("DISCOVERY"),
                Some(2),
            ),
        )
        .unwrap();
        assert_eq!(get_all_artists(&c).unwrap().len(), 1);
        let albums = get_all_albums(&c).unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].track_count, 2);
        assert_eq!(get_all_artists(&c).unwrap()[0].track_count, 2);
    }

    #[test]
    fn same_album_title_by_different_artists_stays_separate() {
        let c = db();
        insert_track(&c, &track("1", "a", Some("A"), Some("Greatest Hits"), None)).unwrap();
        insert_track(&c, &track("2", "b", Some("B"), Some("Greatest Hits"), None)).unwrap();
        assert_eq!(get_all_albums(&c).unwrap().len(), 2);
    }

    #[test]
    fn track_without_artist_album_or_title_is_importable() {
        let c = db();
        assert!(insert_track(&c, &track("1", "  ", None, None, None)).unwrap());
        let t = &get_all_tracks(&c).unwrap()[0];
        assert_eq!(t.title, "Unknown Title");
        assert!(t.artist_id.is_none() && t.album_id.is_none() && t.artwork_path.is_none());
        assert_eq!(t.file_path.as_deref(), Some("1"));
    }

    #[test]
    fn album_tracks_keep_disc_and_track_order() {
        let c = db();
        let mut t3 = track("3", "Third", Some("A"), Some("Al"), Some(1));
        t3.disc_number = Some(2);
        insert_track(&c, &t3).unwrap();
        insert_track(&c, &track("2", "Zed", Some("A"), Some("Al"), Some(2))).unwrap();
        insert_track(&c, &track("1", "Alpha", Some("A"), Some("Al"), Some(1))).unwrap();
        let album = get_all_albums(&c).unwrap()[0].id;
        let titles: Vec<_> = get_tracks_by_album(&c, album)
            .unwrap()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, ["Alpha", "Zed", "Third"]);
    }

    #[test]
    fn album_picks_up_year_and_artwork_from_later_tracks() {
        let c = db();
        insert_track(&c, &track("1", "a", Some("A"), Some("Al"), Some(1))).unwrap();
        let mut t = track("2", "b", Some("A"), Some("Al"), Some(2));
        t.year = Some(2001);
        t.artwork_path = Some("art.jpg".into());
        insert_track(&c, &t).unwrap();
        let album = &get_all_albums(&c).unwrap()[0];
        assert_eq!(album.year, Some(2001));
        assert_eq!(album.artwork_path.as_deref(), Some("art.jpg"));
        assert_eq!(
            get_all_artists(&c).unwrap()[0].image_path.as_deref(),
            Some("art.jpg")
        );
    }

    #[test]
    fn tracks_by_artist_and_search() {
        let c = db();
        insert_track(
            &c,
            &track(
                "1",
                "Around the World",
                Some("Daft Punk"),
                Some("Homework"),
                Some(1),
            ),
        )
        .unwrap();
        insert_track(
            &c,
            &track("2", "Heroes", Some("David Bowie"), Some("Heroes"), Some(1)),
        )
        .unwrap();
        insert_track(&c, &track("3", "100% Pure_Love", None, None, None)).unwrap();
        let artist = get_all_artists(&c)
            .unwrap()
            .into_iter()
            .find(|a| a.name == "Daft Punk")
            .unwrap();
        assert_eq!(get_tracks_by_artist(&c, artist.id).unwrap().len(), 1);
        assert_eq!(search_tracks(&c, "daft", 50).unwrap().len(), 1);
        assert_eq!(search_tracks(&c, "homework world", 50).unwrap().len(), 1);
        assert_eq!(search_tracks(&c, "heroes", 50).unwrap().len(), 1);
        assert_eq!(search_tracks(&c, "100%", 50).unwrap().len(), 1);
        assert_eq!(search_tracks(&c, "%", 50).unwrap().len(), 1);
        assert!(search_tracks(&c, "   ", 50).unwrap().is_empty());
    }

    #[test]
    fn liked_tracks_and_ordered_playlists() {
        let c = db();
        for (i, n) in ["a", "b", "c"].iter().enumerate() {
            insert_track(&c, &track(&i.to_string(), n, None, None, None)).unwrap();
        }
        c.execute(
            "INSERT INTO liked_tracks (track_id, liked_at) VALUES (2, 10)",
            [],
        )
        .unwrap();
        let liked = get_liked_tracks(&c).unwrap();
        assert_eq!(liked.len(), 1);
        assert!(liked[0].liked);

        c.execute(
            "INSERT INTO playlists (name, created_at, updated_at) VALUES ('P', 1, 1)",
            [],
        )
        .unwrap();
        // Inserted out of order on purpose; position decides, and a track may repeat.
        for (track_id, pos) in [(3, 2), (1, 0), (2, 1), (1, 3)] {
            c.execute(
                "INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (1, ?1, ?2)",
                [track_id, pos],
            )
            .unwrap();
        }
        let detail = get_playlist(&c, 1).unwrap().unwrap();
        let ids: Vec<_> = detail.entries.iter().map(|e| e.track.id).collect();
        assert_eq!(ids, [1, 2, 3, 1]);
        assert_eq!(detail.playlist.track_count, 4);
        assert_eq!(get_playlists(&c).unwrap().len(), 1);
        assert!(get_playlist(&c, 99).unwrap().is_none());
    }

    #[test]
    fn get_local_track_paths_returns_only_local_sources() {
        let c = db();
        insert_track(
            &c,
            &track(
                "C:/Music/song1.mp3",
                "Song 1",
                Some("A"),
                Some("Al"),
                Some(1),
            ),
        )
        .unwrap();
        insert_track(
            &c,
            &track(
                "C:/Music/song2.flac",
                "Song 2",
                Some("A"),
                Some("Al"),
                Some(2),
            ),
        )
        .unwrap();
        // Insert a non-local track
        let mut remote = track(
            "https://example.com/song3.mp3",
            "Song 3",
            Some("B"),
            Some("Bl"),
            Some(1),
        );
        remote.source = "youtube".into();
        remote.source_ref = "https://example.com/song3.mp3".into();
        insert_track(&c, &remote).unwrap();

        let paths = get_local_track_paths(&c).unwrap();
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&"C:/Music/song1.mp3".to_string()));
        assert!(paths.contains(&"C:/Music/song2.flac".to_string()));
    }

    #[test]
    fn get_local_track_paths_handles_empty_database() {
        let c = db();
        let paths = get_local_track_paths(&c).unwrap();
        assert!(paths.is_empty());
    }

    #[test]
    fn get_local_track_paths_handles_no_local_tracks() {
        let c = db();
        let mut remote = track(
            "https://example.com/song.mp3",
            "Song",
            Some("A"),
            Some("Al"),
            Some(1),
        );
        remote.source = "soundcloud".into();
        remote.source_ref = "https://example.com/song.mp3".into();
        insert_track(&c, &remote).unwrap();

        let paths = get_local_track_paths(&c).unwrap();
        assert!(paths.is_empty());
    }
}
