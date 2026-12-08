use serde::Serialize;

/// A playable item. Artist, album and artwork are all optional so that a
/// track with poor metadata can still live in the library.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: i64,
    pub title: String,
    pub artist_id: Option<i64>,
    pub artist_name: Option<String>,
    pub album_id: Option<i64>,
    pub album_title: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub duration_ms: u64,
    pub year: Option<i32>,
    pub genre: Option<String>,
    /// Provider that owns this track ("local" for now).
    pub source: String,
    /// Provider-specific identifier (the absolute file path for local tracks).
    pub source_ref: String,
    /// Convenience copy of `source_ref` when `source == "local"`.
    pub file_path: Option<String>,
    /// Track artwork, falling back to the album artwork.
    pub artwork_path: Option<String>,
    pub added_at: i64,
    pub liked: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub id: i64,
    pub name: String,
    /// Explicit artist image, falling back to the artwork of one of their albums.
    pub image_path: Option<String>,
    pub album_count: u32,
    pub track_count: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: i64,
    pub title: String,
    pub artist_id: Option<i64>,
    pub artist_name: Option<String>,
    pub year: Option<i32>,
    pub artwork_path: Option<String>,
    pub track_count: u32,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub track_count: u32,
    pub duration_ms: u64,
}

/// A track's slot inside a playlist. `entry_id` is unique per slot so the same
/// track can appear more than once and still be reordered/removed precisely.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistEntry {
    pub entry_id: i64,
    pub position: u32,
    pub track: Track,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistDetail {
    #[serde(flatten)]
    pub playlist: Playlist,
    pub entries: Vec<PlaylistEntry>,
}

/// Metadata gathered by the scanner, ready to be stored.
#[derive(Debug, Clone, Default)]
pub struct NewTrack {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub duration_ms: u64,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub source: String,
    pub source_ref: String,
    pub artwork_path: Option<String>,
}
