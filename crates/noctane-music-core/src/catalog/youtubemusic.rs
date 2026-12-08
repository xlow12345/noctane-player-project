//! Pure YouTube Music InnerTube request builders.
//!
//! These helpers construct request bodies for InnerTube endpoints without performing
//! any I/O. Desktop adapters and shared-core callers must preserve the exact JSON
//! structure and values produced here.

/// Builds the InnerTube `/search` request body. InnerTube requires the client
/// identity nested under `context.client` (not top-level `client`).
pub fn search_body(query: &str) -> serde_json::Value {
    serde_json::json!({
        "context": {
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": "1.20250101.00.00",
            },
        },
        "query": query,
    })
}

/// Builds the InnerTube `/next` request body. InnerTube requires the client
/// identity nested under `context.client` (not top-level `client`), plus
/// `contentCheckOk`/`racyCheckOk` for full-length content.
pub fn watch_next_body(video_id: &str) -> serde_json::Value {
    serde_json::json!({
        "context": {
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": "1.20250101.00.00",
            },
        },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    })
}

/// Walk the InnerTube `/next` recommendation array.
///
/// The canonical path is
/// `contents.twoColumnWatchNextResults.secondaryResults.results`. The old
/// parser duplicated the `secondaryResults` lookup, which never matched a
/// real response and silently returned an empty recommendation list. This
/// helper keeps the canonical path and falls back to scanning the
/// `secondaryResults` object for the first array it finds, so the parser
/// survives minor InnerTube reshaping.
pub fn secondary_results_array(value: &serde_json::Value) -> Option<&[serde_json::Value]> {
    value
        .get("contents")
        .and_then(|c| c.get("twoColumnWatchNextResults"))
        .and_then(|c| c.get("secondaryResults"))
        .and_then(|c| c.get("results"))
        .and_then(|c| c.as_array())
        .map(|arr| arr.as_slice())
        .or_else(|| {
            value
                .get("contents")
                .and_then(|c| c.get("twoColumnWatchNextResults"))
                .and_then(|c| c.get("secondaryResults"))
                .and_then(|c| c.as_array())
                .map(|arr| {
                    arr.iter()
                        .find(|v| {
                            v.is_object()
                                && (v.get("results").and_then(|r| r.as_array()).is_some()
                                    || v.get("compactVideoRenderer").is_some()
                                    || v.get("musicResponsiveListItemRenderer").is_some())
                        })
                        .and_then(|v| v.get("results"))
                        .and_then(|r| r.as_array())
                        .map(|arr| arr.as_slice())
                        .unwrap_or(&[] as &[serde_json::Value])
                })
                .filter(|s| !s.is_empty())
        })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedWatchNext {
    pub tracks: Vec<CatalogTrack>,
    pub raw_item_count: usize,
}

pub fn parse_watch_next(value: &serde_json::Value) -> ParsedWatchNext {
    let contents = secondary_results_array(value);
    let raw_item_count = contents.map(|a| a.len()).unwrap_or(0);
    let mut tracks = Vec::new();
    if let Some(contents) = contents {
        for item in contents {
            if let Some(renderer) = item
                .get("compactVideoRenderer")
                .or_else(|| item.get("musicResponsiveListItemRenderer"))
            {
                if let Some(track) = map_song(
                    renderer,
                    &first_run(renderer, "title").unwrap_or("Unknown".to_string()),
                ) {
                    tracks.push(track);
                }
            }
        }
    }
    ParsedWatchNext {
        tracks,
        raw_item_count,
    }
}

use crate::catalog::model::{
    entity_key, CatalogAlbum, CatalogArtist, CatalogArtistCredit, CatalogTrack, EntityRef,
    HomeItem, HomeSection, Playback, PlaybackKind, ProviderId,
};

/// Item kind discovered during parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    Song,
    Artist,
    Album,
    Playlist,
    Unknown,
}

/// Walk the tabs of a browse response, handling both singleColumn and
/// twoColumn browse result renderers.
pub fn browse_tabs(value: &serde_json::Value) -> Option<&[serde_json::Value]> {
    value
        .get("contents")
        .and_then(|c| c.get("singleColumnBrowseResultsRenderer"))
        .and_then(|c| c.get("tabs"))
        .and_then(|t| t.as_array())
        .map(|arr| arr.as_slice())
        .or_else(|| {
            value
                .get("contents")
                .and_then(|c| c.get("twoColumnBrowseResultsRenderer"))
                .and_then(|c| c.get("tabs"))
                .and_then(|t| t.as_array())
                .map(|arr| arr.as_slice())
        })
}

pub fn flex_title(renderer: &serde_json::Value) -> Option<String> {
    renderer
        .get("title")
        .and_then(|t| t.get("runs"))
        .and_then(|r| r.as_array())
        .and_then(|arr| arr.first())
        .and_then(|run| run.get("text").and_then(serde_json::Value::as_str))
        .map(|s| s.to_string())
}

fn runs_joined_text(runs: &[serde_json::Value]) -> Option<String> {
    let joined: String = runs
        .iter()
        .filter_map(|run| run.get("text").and_then(serde_json::Value::as_str))
        .collect();
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn artist_credit_text_node(renderer: &serde_json::Value) -> Option<&serde_json::Value> {
    renderer.get("artistText").or_else(|| {
        renderer
            .get("flexColumns")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.get(1))
            .and_then(|col| col.get("musicResponsiveListItemFlexColumnRenderer"))
            .and_then(|fc| fc.get("text"))
    })
}

fn artist_credit_runs(renderer: &serde_json::Value) -> Option<&Vec<serde_json::Value>> {
    artist_credit_text_node(renderer)
        .and_then(|t| t.get("runs"))
        .and_then(|r| r.as_array())
}

fn valid_artist_browse_id(id: &str) -> bool {
    id.starts_with("UC") || id.starts_with("MPLA") || id.starts_with("MPLY")
}

fn first_artist_ref_from_runs(runs: &[serde_json::Value]) -> Option<EntityRef> {
    for run in runs {
        let id = run
            .get("navigationEndpoint")
            .and_then(|e| e.get("browseEndpoint"))
            .and_then(|b| b.get("browseId"))
            .and_then(serde_json::Value::as_str);
        if let Some(id) = id {
            if valid_artist_browse_id(id) {
                return Some(EntityRef {
                    provider: ProviderId::YouTubeMusic,
                    id: id.to_string(),
                });
            }
        }
    }
    None
}

fn artist_credits_from_runs(runs: &[serde_json::Value]) -> Option<Vec<CatalogArtistCredit>> {
    let mut credits: Vec<CatalogArtistCredit> = Vec::new();
    for run in runs {
        let text = run
            .get("text")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if text.is_empty() {
            continue;
        }
        let artist_ref = run
            .get("navigationEndpoint")
            .and_then(|e| e.get("browseEndpoint"))
            .and_then(|b| b.get("browseId"))
            .and_then(serde_json::Value::as_str)
            .and_then(|id| {
                if valid_artist_browse_id(id) {
                    Some(EntityRef {
                        provider: ProviderId::YouTubeMusic,
                        id: id.to_string(),
                    })
                } else {
                    None
                }
            });
        credits.push(CatalogArtistCredit {
            text: text.to_string(),
            artist_ref,
        });
    }
    if credits.is_empty() {
        None
    } else {
        Some(credits)
    }
}

/// Extract the artist name from a song renderer. InnerTube puts it in
/// `artistText` for musicResponsiveListItemRenderer; the secondary
/// artist flex-column text is the fallback source. All relevant run text
/// values are joined in display order, preserving separators.
pub fn flex_artist_name(renderer: &serde_json::Value) -> Option<String> {
    artist_credit_runs(renderer)
        .and_then(|runs| runs_joined_text(runs))
        .or_else(|| flex_title(renderer))
}

/// Extract per-run artist credit segments (text and optional artist refs) in display order.
pub fn flex_artist_credits(renderer: &serde_json::Value) -> Option<Vec<CatalogArtistCredit>> {
    artist_credit_runs(renderer).and_then(|runs| artist_credits_from_runs(runs))
}

/// Extract the album title from a song renderer. InnerTube puts it in
/// `albumTitleText` (or the older `albumText`) for musicResponsiveListItemRenderer.
pub fn flex_album_title(renderer: &serde_json::Value) -> Option<String> {
    renderer
        .get("albumTitleText")
        .or_else(|| renderer.get("albumText"))
        .and_then(|t| t.get("runs"))
        .and_then(|r| r.as_array())
        .and_then(|arr| arr.first())
        .and_then(|run| run.get("text").and_then(serde_json::Value::as_str))
        .map(|s| s.to_string())
}

/// Walk the flex columns of a song renderer and return the browseId of the
/// column whose title matches `label` (case-insensitive), when it carries a
/// browseEndpoint. Used to recover artist (UC...) and album (MPREb_...)
/// references that the recommendation endpoint includes but the song
/// renderer's top-level fields do not.
pub fn flex_browse_id_for(renderer: &serde_json::Value, label: &str) -> Option<String> {
    let columns = renderer.get("flexColumns").and_then(|c| c.as_array())?;
    for col in columns {
        let Some(col_renderer) = col.get("musicResponsiveListItemFlexColumnRenderer") else {
            continue;
        };
        let Some(title) = col_renderer
            .get("title")
            .and_then(|t| t.get("runs"))
            .and_then(|r| r.as_array())
            .and_then(|arr| arr.first())
            .and_then(|run| run.get("text").and_then(serde_json::Value::as_str))
            .map(|s| s.to_string())
        else {
            continue;
        };
        if !title.eq_ignore_ascii_case(label) {
            continue;
        }
        let browse_id = col_renderer
            .get("navigationEndpoint")
            .and_then(|e| e.get("browseEndpoint"))
            .and_then(|b| b.get("browseId"))
            .and_then(serde_json::Value::as_str)
            .map(|s| s.to_string());
        if browse_id.is_some() {
            return browse_id;
        }
    }
    None
}

/// Extract text from flexColumns[index] for home feed items that store
/// metadata in flex columns instead of top-level fields.
pub fn flex_column_text(renderer: &serde_json::Value, index: usize) -> Option<String> {
    renderer
        .get("flexColumns")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.get(index))
        .and_then(|col| col.get("musicResponsiveListItemFlexColumnRenderer"))
        .and_then(|fc| fc.get("text"))
        .and_then(|t| t.get("runs"))
        .and_then(|r| r.as_array())
        .and_then(|arr| arr.first())
        .and_then(|run| run.get("text").and_then(serde_json::Value::as_str))
        .map(|s| s.to_string())
}

/// Extract the title from flexColumns[index] (home feed songs store title in column 0).
pub fn flex_column_title(renderer: &serde_json::Value, index: usize) -> Option<String> {
    flex_column_text(renderer, index)
}

pub fn first_run(renderer: &serde_json::Value, key: &str) -> Option<String> {
    renderer
        .get(key)
        .and_then(|t| t.get("runs"))
        .and_then(|r| r.as_array())
        .and_then(|arr| arr.first())
        .and_then(|run| run.get("text").and_then(serde_json::Value::as_str))
        .map(|s| s.to_string())
}

pub fn watch_endpoint_in_flex(renderer: &serde_json::Value, index: usize) -> Option<String> {
    renderer
        .get("flexColumns")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.get(index))
        .and_then(|col| col.get("musicResponsiveListItemFlexColumnRenderer"))
        .and_then(|col| col.get("navigationEndpoint"))
        .and_then(|e| e.get("watchEndpoint"))
        .and_then(|e| e.get("videoId"))
        .and_then(serde_json::Value::as_str)
        .map(|s| s.to_string())
}

pub fn browse_endpoint_in_flex(renderer: &serde_json::Value, index: usize) -> Option<String> {
    renderer
        .get("flexColumns")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.get(index))
        .and_then(|col| col.get("musicResponsiveListItemFlexColumnRenderer"))
        .and_then(|col| col.get("navigationEndpoint"))
        .and_then(|e| e.get("browseEndpoint"))
        .and_then(|b| b.get("browseId"))
        .and_then(serde_json::Value::as_str)
        .map(|s| s.to_string())
}

/// Extract a video ID from a nested watch endpoint inside the overlay
/// play button (e.g. home feed section 0 items that have no top-level
/// navigationEndpoint but carry the video ID in
/// overlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchEndpoint).
pub fn nested_watch_endpoint_video_id(renderer: &serde_json::Value) -> Option<String> {
    renderer
        .get("overlay")
        .and_then(|o| o.get("musicItemThumbnailOverlayRenderer"))
        .and_then(|o| o.get("content"))
        .and_then(|c| c.get("musicPlayButtonRenderer"))
        .and_then(|c| c.get("playNavigationEndpoint"))
        .and_then(|e| e.get("watchEndpoint"))
        .and_then(|e| e.get("videoId"))
        .and_then(serde_json::Value::as_str)
        .map(|s| s.to_string())
}

pub fn thumbnail_url(renderer: &serde_json::Value) -> Option<String> {
    thumbnail_from_thumbnail_field(renderer).or_else(|| two_row_thumbnail(renderer))
}

fn best_thumbnail_url(thumbnails: &[serde_json::Value]) -> Option<String> {
    thumbnails
        .iter()
        .map(|t| {
            (
                t.get("width")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                t.get("url")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            )
        })
        .max_by_key(|(w, _)| *w)
        .map(|(_, url)| url)
}

pub fn thumbnail_from_thumbnail_field(renderer: &serde_json::Value) -> Option<String> {
    renderer.get("thumbnail").and_then(|thumb| {
        thumb
            .get("thumbnails")
            .and_then(|t| t.as_array())
            .and_then(|arr| best_thumbnail_url(arr))
            .or_else(|| {
                thumb
                    .get("musicThumbnailRenderer")
                    .and_then(|t| t.get("thumbnail"))
                    .and_then(|t| t.get("thumbnails"))
                    .and_then(|t| t.as_array())
                    .and_then(|arr| best_thumbnail_url(arr))
            })
    })
}

pub fn two_row_thumbnail(r: &serde_json::Value) -> Option<String> {
    r.get("thumbnailRenderer")
        .and_then(|t| t.get("musicThumbnailRenderer"))
        .and_then(|t| t.get("thumbnail"))
        .and_then(|t| t.get("thumbnails"))
        .and_then(|t| t.as_array())
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url").and_then(serde_json::Value::as_str))
        .map(|s| s.to_string())
}

pub fn duration_ms(renderer: &serde_json::Value) -> Option<u64> {
    renderer
        .get("duration")
        .and_then(|d| d.get("durationText"))
        .and_then(|t| t.get("simpleText"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| parse_duration(s))
}

pub fn parse_duration(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.split(':').collect();
    match parts.len() {
        2 => parts[0]
            .trim()
            .parse::<u64>()
            .ok()
            .map(|m| m * 60)
            .and_then(|m| parts[1].trim().parse::<u64>().ok().map(|s| m + s)),
        3 => parts[0]
            .trim()
            .parse::<u64>()
            .ok()
            .map(|h| h * 3600)
            .and_then(|h| parts[1].trim().parse::<u64>().ok().map(|m| h + m * 60))
            .and_then(|hm| parts[2].trim().parse::<u64>().ok().map(|s| hm + s)),
        _ => None,
    }
}

pub fn classify_item(renderer: &serde_json::Value) -> (String, ItemKind) {
    let nav = renderer.get("navigationEndpoint");

    // Songs: check top-level watchEndpoint first
    if let Some(video_id) = nav
        .and_then(|e| e.get("watchEndpoint"))
        .and_then(|e| e.get("videoId"))
        .and_then(serde_json::Value::as_str)
    {
        return (video_id.to_string(), ItemKind::Song);
    }

    // Songs may also carry the video ID nested in the overlay play button
    // (e.g. home feed section 0 items that have no top-level navigationEndpoint).
    if let Some(video_id) = nested_watch_endpoint_video_id(renderer) {
        return (video_id.to_string(), ItemKind::Song);
    }

    // Songs may carry a watch endpoint in flex columns (supported by map_song).
    if let Some(video_id) = watch_endpoint_in_flex(renderer, 0) {
        return (video_id.to_string(), ItemKind::Song);
    }

    // Albums and artists: browseEndpoint with a recognized prefix.
    if let Some(browse_id) = nav
        .and_then(|e| e.get("browseEndpoint"))
        .and_then(|b| b.get("browseId"))
        .and_then(serde_json::Value::as_str)
    {
        if browse_id.starts_with("MPREb_") {
            return (browse_id.to_string(), ItemKind::Album);
        }
        if browse_id.starts_with("UC")
            || browse_id.starts_with("MPLA")
            || browse_id.starts_with("MPLY")
        {
            return (browse_id.to_string(), ItemKind::Artist);
        }
        // VLRDCLAK5uy_ = YouTube Music playlist
        if browse_id.starts_with("VLRDCLAK5uy_")
            || browse_id.starts_with("VLPL")
            || browse_id.starts_with("MPSPPL")
        {
            return (browse_id.to_string(), ItemKind::Playlist);
        }
    }

    ("".to_string(), ItemKind::Unknown)
}

/// Build an `EntityRef` for the artist of a song renderer, when the response
/// carries one. Prefers the labeled "Artist" flex-column reference; falls back
/// to the first valid artist browse endpoint in artist-text runs (display order).
/// InnerTube artist browseIds start with `UC` (channel), `MPLA`
/// (multi-part album/artist) or `MPLY` (playlist); anything else is ignored
/// so we never fabricate a reference.
pub fn flex_artist_ref(renderer: &serde_json::Value) -> Option<EntityRef> {
    if let Some(id) = flex_browse_id_for(renderer, "Artist") {
        if valid_artist_browse_id(&id) {
            return Some(EntityRef {
                provider: ProviderId::YouTubeMusic,
                id,
            });
        }
    }
    artist_credit_runs(renderer).and_then(|runs| first_artist_ref_from_runs(runs))
}

/// Build an `EntityRef` for the album of a song renderer, when the response
/// carries one. InnerTube album browseIds start with `MPREb_`; anything
/// else is ignored so we never fabricate a reference.
pub fn flex_album_ref(renderer: &serde_json::Value) -> Option<EntityRef> {
    let id = flex_browse_id_for(renderer, "Album")?;
    if id.starts_with("MPREb_") {
        Some(EntityRef {
            provider: ProviderId::YouTubeMusic,
            id,
        })
    } else {
        None
    }
}

pub fn map_song(renderer: &serde_json::Value, title: &str) -> Option<CatalogTrack> {
    let video_id = renderer
        .get("navigationEndpoint")
        .and_then(|e| e.get("watchEndpoint"))
        .and_then(|e| e.get("videoId"))
        .and_then(serde_json::Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| watch_endpoint_in_flex(renderer, 0))
        .or_else(|| nested_watch_endpoint_video_id(renderer))?;
    let video_id_clone = video_id.clone();

    // Title: top-level title first, then flexColumns[0] (home feed layout).
    let title = first_run(renderer, "title")
        .or_else(|| flex_column_title(renderer, 0))
        .unwrap_or_else(|| title.to_string());

    let artist_name = flex_artist_name(renderer).or_else(|| flex_column_text(renderer, 1));
    let artist_ref = flex_artist_ref(renderer);
    let artist_credits = flex_artist_credits(renderer);

    Some(CatalogTrack {
        key: entity_key(ProviderId::YouTubeMusic, &video_id),
        provider: ProviderId::YouTubeMusic,
        provider_id: video_id,
        title,
        artist_name,
        artist_ref,
        artist_credits,
        album_title: flex_album_title(renderer),
        album_ref: flex_album_ref(renderer),
        duration_ms: duration_ms(renderer).unwrap_or(0),
        artwork_url: thumbnail_url(renderer),
        release_date: None,
        explicit: false,
        external_url: Some(format!(
            "https://music.youtube.com/watch?v={video_id_clone}"
        )),
        license: None,
        license_url: None,
        isrc: None,
        musicbrainz_id: None,
        playback: Playback::full(),
    })
}

pub fn map_artist(renderer: &serde_json::Value, name: &str) -> Option<CatalogArtist> {
    let browse_id = renderer
        .get("navigationEndpoint")
        .and_then(|e| e.get("browseEndpoint"))
        .and_then(|b| b.get("browseId"))
        .and_then(serde_json::Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| browse_endpoint_in_flex(renderer, 1))?;
    let browse_id_clone = browse_id.clone();

    // Artist name: top-level title first, then flexColumns[0] (home feed layout).
    let name = first_run(renderer, "title")
        .or_else(|| flex_column_text(renderer, 0))
        .unwrap_or_else(|| name.to_string());

    Some(CatalogArtist {
        key: entity_key(ProviderId::YouTubeMusic, &browse_id),
        provider: ProviderId::YouTubeMusic,
        provider_id: browse_id,
        name,
        image_url: thumbnail_url(renderer),
        followers: None,
        album_count: None,
        external_url: Some(format!(
            "https://music.youtube.com/channel/{browse_id_clone}"
        )),
        playback: PlaybackKind::Full,
    })
}

pub fn map_album(renderer: &serde_json::Value, title: &str) -> Option<CatalogAlbum> {
    let browse_id = renderer
        .get("navigationEndpoint")
        .and_then(|e| e.get("browseEndpoint"))
        .and_then(|b| b.get("browseId"))
        .and_then(serde_json::Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| browse_endpoint_in_flex(renderer, 1))?;
    let browse_id_clone = browse_id.clone();

    // Album title: top-level title first, then flexColumns[0] (home feed layout).
    let title = first_run(renderer, "title")
        .or_else(|| flex_column_text(renderer, 0))
        .unwrap_or_else(|| title.to_string());

    // Artist name: flexColumns[1] typically holds the artist for home feed album items.
    let artist_name = flex_column_text(renderer, 1);

    Some(CatalogAlbum {
        key: entity_key(ProviderId::YouTubeMusic, &browse_id),
        provider: ProviderId::YouTubeMusic,
        provider_id: browse_id,
        title,
        artist_name,
        artist_ref: None,
        artist_credits: None,
        artwork_url: thumbnail_url(renderer),
        release_date: None,
        track_count: None,
        external_url: Some(format!(
            "https://music.youtube.com/browse/{browse_id_clone}"
        )),
        license: None,
        playback: PlaybackKind::Full,
        release_type: None,
    })
}

/// Process a single renderer from search results, classifying it as song/artist/album.
pub fn process_search_item(
    renderer: &serde_json::Value,
    tracks: &mut Vec<CatalogTrack>,
    artists: &mut Vec<CatalogArtist>,
    albums: &mut Vec<CatalogAlbum>,
) {
    let (id, kind) = classify_item(renderer);
    if id.is_empty() {
        return;
    }
    let title = first_run(renderer, "title").unwrap_or("Unknown".to_string());

    match kind {
        ItemKind::Song => {
            if let Some(track) = map_song(renderer, &title) {
                tracks.push(track);
            }
        }
        ItemKind::Album => {
            if let Some(album) = map_album(renderer, &title) {
                albums.push(album);
            }
        }
        ItemKind::Artist => {
            if let Some(artist) = map_artist(renderer, &title) {
                artists.push(artist);
            }
        }
        ItemKind::Playlist | ItemKind::Unknown => {}
    }
}

/// Process a slice of search result items.
pub fn process_search_items(
    items: &[serde_json::Value],
    tracks: &mut Vec<CatalogTrack>,
    artists: &mut Vec<CatalogArtist>,
    albums: &mut Vec<CatalogAlbum>,
) {
    for item in items {
        let Some(renderer) = item
            .get("musicResponsiveListItemRenderer")
            .or_else(|| item.get("musicTwoRowItemRenderer"))
        else {
            continue;
        };
        process_search_item(renderer, tracks, artists, albums);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeShelfDiagnostics {
    pub title: String,
    pub classified: u32,
    pub mapped: u32,
    pub discarded: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedHomeSections {
    pub sections: Vec<HomeSection>,
    pub shelf_diagnostics: Vec<HomeShelfDiagnostics>,
}

pub fn parse_home_sections(value: &serde_json::Value) -> ParsedHomeSections {
    let mut sections = Vec::new();
    let mut shelf_diagnostics = Vec::new();
    // YouTube Music home responses use singleColumnBrowseResultsRenderer
    // with tabs containing sectionListRenderer.
    let contents = value
        .get("contents")
        .and_then(|c| c.get("singleColumnBrowseResultsRenderer"))
        .and_then(|c| c.get("tabs"))
        .and_then(|t| t.as_array())
        .and_then(|arr| {
            arr.iter()
                .find_map(|tab| tab.get("tabRenderer").and_then(|tr| tr.get("content")))
        })
        .and_then(|content| content.get("sectionListRenderer"))
        .and_then(|c| c.get("contents"))
        .and_then(|c| c.as_array());
    if let Some(contents) = contents {
        for item_section in contents {
            if let Some(renderer) = item_section
                .get("musicShelfRenderer")
                .or_else(|| item_section.get("musicCarouselShelfRenderer"))
            {
                let title = first_run(renderer, "title").unwrap_or("Recommended".to_string());
                let mut shelf_items = Vec::new();
                let mut classified = 0u32;
                let mut mapped = 0u32;
                let mut discarded = 0u32;
                if let Some(contents) = renderer.get("contents").and_then(|c| c.as_array()) {
                    for entry in contents {
                        if let Some(item_renderer) = entry
                            .get("musicResponsiveListItemRenderer")
                            .or_else(|| entry.get("musicTwoRowItemRenderer"))
                        {
                            classified += 1;
                            let (id, kind) = classify_item(item_renderer);
                            if id.is_empty() {
                                discarded += 1;
                                continue;
                            }
                            match kind {
                                ItemKind::Song => {
                                    let title = first_run(item_renderer, "title")
                                        .unwrap_or("Unknown".to_string());
                                    if let Some(track) = map_song(item_renderer, &title) {
                                        shelf_items.push(HomeItem::Track(track));
                                        mapped += 1;
                                    } else {
                                        discarded += 1;
                                    }
                                }
                                ItemKind::Artist => {
                                    let name = first_run(item_renderer, "title")
                                        .unwrap_or("Unknown Artist".to_string());
                                    if let Some(artist) = map_artist(item_renderer, &name) {
                                        shelf_items.push(HomeItem::Artist(artist));
                                        mapped += 1;
                                    } else {
                                        discarded += 1;
                                    }
                                }
                                ItemKind::Album => {
                                    let title = first_run(item_renderer, "title")
                                        .unwrap_or("Unknown Album".to_string());
                                    if let Some(album) = map_album(item_renderer, &title) {
                                        shelf_items.push(HomeItem::Album(album));
                                        mapped += 1;
                                    } else {
                                        discarded += 1;
                                    }
                                }
                                ItemKind::Unknown => {
                                    discarded += 1;
                                }
                                ItemKind::Playlist => {
                                    discarded += 1;
                                }
                            }
                        }
                    }
                }
                if !shelf_items.is_empty() {
                    sections.push(HomeSection {
                        title: title.clone(),
                        items: shelf_items,
                    });
                }
                shelf_diagnostics.push(HomeShelfDiagnostics {
                    title,
                    classified,
                    mapped,
                    discarded,
                });
            }
        }
    }
    ParsedHomeSections {
        sections,
        shelf_diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next_response(items: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {
                        "results": items
                    }
                }
            }
        })
    }

    fn browse_response_single_column(tabs: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": tabs
                }
            }
        })
    }

    fn browse_response_two_column(tabs: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": tabs
                }
            }
        })
    }

    #[test]
    fn search_body_wraps_client_under_context() {
        let body = search_body("test query");
        assert!(
            body.get("context").is_some(),
            "body must have a context object"
        );
        let client = body
            .get("context")
            .and_then(|c| c.get("client"))
            .expect("context.client must be present");
        assert_eq!(
            client.get("clientName").and_then(serde_json::Value::as_str),
            Some("WEB_REMIX")
        );
        assert_eq!(
            client
                .get("clientVersion")
                .and_then(serde_json::Value::as_str),
            Some("1.20250101.00.00")
        );
        assert_eq!(
            body.get("query").and_then(serde_json::Value::as_str),
            Some("test query")
        );
    }

    #[test]
    fn search_body_has_no_top_level_client() {
        let body = search_body("test query");
        assert!(
            body.get("client").is_none(),
            "top-level client must not be present; InnerTube requires context.client"
        );
    }

    #[test]
    fn search_body_has_exact_structure_and_values() {
        let body = search_body("test query");
        assert_eq!(
            body,
            serde_json::json!({
                "context": {
                    "client": {
                        "clientName": "WEB_REMIX",
                        "clientVersion": "1.20250101.00.00",
                    },
                },
                "query": "test query",
            })
        );
    }

    #[test]
    fn watch_next_body_wraps_client_under_context() {
        let body = watch_next_body("dQw4w9WgXcQ");
        assert!(
            body.get("context").is_some(),
            "body must have a context object"
        );
        let client = body
            .get("context")
            .and_then(|c| c.get("client"))
            .expect("context.client must be present");
        assert_eq!(
            client.get("clientName").and_then(serde_json::Value::as_str),
            Some("WEB_REMIX")
        );
        assert_eq!(
            client
                .get("clientVersion")
                .and_then(serde_json::Value::as_str),
            Some("1.20250101.00.00")
        );
        assert_eq!(
            body.get("videoId").and_then(serde_json::Value::as_str),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            body.get("contentCheckOk"),
            Some(&serde_json::Value::Bool(true))
        );
        assert_eq!(
            body.get("racyCheckOk"),
            Some(&serde_json::Value::Bool(true))
        );
    }

    #[test]
    fn watch_next_body_has_no_top_level_client() {
        let body = watch_next_body("dQw4w9WgXcQ");
        assert!(
            body.get("client").is_none(),
            "top-level client must not be present; InnerTube requires context.client"
        );
    }

    #[test]
    fn watch_next_body_has_exact_structure_and_values() {
        let body = watch_next_body("dQw4w9WgXcQ");
        assert_eq!(
            body,
            serde_json::json!({
                "context": {
                    "client": {
                        "clientName": "WEB_REMIX",
                        "clientVersion": "1.20250101.00.00",
                    },
                },
                "videoId": "dQw4w9WgXcQ",
                "contentCheckOk": true,
                "racyCheckOk": true,
            })
        );
    }

    #[test]
    fn secondary_results_array_finds_results_under_the_canonical_path() {
        let value = next_response(vec![serde_json::json!({
            "musicResponsiveListItemRenderer": { "id": "v1" }
        })]);
        let arr = secondary_results_array(&value).expect("expected a results array");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["musicResponsiveListItemRenderer"]["id"], "v1");
    }

    #[test]
    fn secondary_results_array_returns_none_when_results_is_missing() {
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {}
                }
            }
        });
        assert!(secondary_results_array(&value).is_none());
    }

    #[test]
    fn watch_next_parser_returns_empty_on_missing_contents() {
        let value = serde_json::json!({});
        let contents = secondary_results_array(&value);
        assert!(
            contents.is_none(),
            "missing contents should yield no results array"
        );
    }

    #[test]
    fn watch_next_parser_returns_empty_on_missing_secondary_results() {
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {}
            }
        });
        let contents = secondary_results_array(&value);
        assert!(
            contents.is_none(),
            "missing secondaryResults should yield no results array"
        );
    }

    #[test]
    fn watch_next_parser_returns_empty_on_missing_results() {
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": {}
                }
            }
        });
        let contents = secondary_results_array(&value);
        assert!(
            contents.is_none(),
            "missing results should yield no results array"
        );
    }

    #[test]
    fn secondary_results_array_fallback_array_with_non_empty_results() {
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": [
                        { "ignored": true },
                        { "results": [ { "musicResponsiveListItemRenderer": { "id": "v1" } } ] }
                    ]
                }
            }
        });
        let arr = secondary_results_array(&value).expect("expected fallback results array");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["musicResponsiveListItemRenderer"]["id"], "v1");
    }

    #[test]
    fn secondary_results_array_fallback_candidate_with_empty_results_returns_none() {
        // Preserves current behavior: fallback candidate is mapped through unwrap_or(&[])
        // and then filtered out by .filter(|s| !s.is_empty()).
        let value = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": [
                        { "results": [] }
                    ]
                }
            }
        });
        assert!(secondary_results_array(&value).is_none());
    }

    #[test]
    fn secondary_results_array_handles_wrong_type_and_null_fields() {
        assert!(secondary_results_array(&serde_json::json!({ "contents": null })).is_none());
        assert!(secondary_results_array(&serde_json::json!({
            "contents": { "twoColumnWatchNextResults": null }
        }))
        .is_none());
        assert!(secondary_results_array(&serde_json::json!({
            "contents": { "twoColumnWatchNextResults": { "secondaryResults": null } }
        }))
        .is_none());
        assert!(secondary_results_array(&serde_json::json!({
            "contents": { "twoColumnWatchNextResults": { "secondaryResults": { "results": null } } }
        }))
        .is_none());
        assert!(secondary_results_array(&serde_json::json!({
            "contents": { "twoColumnWatchNextResults": { "secondaryResults": { "results": "nope" } } }
        })).is_none());
    }

    #[test]
    fn browse_tabs_finds_tabs_in_single_column() {
        let value = browse_response_single_column(vec![
            serde_json::json!({"tabRenderer": {"title": "Songs"}}),
        ]);
        let tabs = browse_tabs(&value).expect("expected tabs from singleColumn");
        assert_eq!(tabs.len(), 1);
    }

    #[test]
    fn browse_tabs_finds_tabs_in_two_column() {
        let value = browse_response_two_column(vec![
            serde_json::json!({"tabRenderer": {"title": "Songs"}}),
        ]);
        let tabs = browse_tabs(&value).expect("expected tabs from twoColumn");
        assert_eq!(tabs.len(), 1);
    }

    #[test]
    fn browse_tabs_returns_none_when_no_tabs() {
        let value = serde_json::json!({ "contents": {} });
        assert!(browse_tabs(&value).is_none());
    }

    #[test]
    fn browse_tabs_returns_none_for_null_or_wrong_type_tabs() {
        let null_tabs = serde_json::json!({
            "contents": { "singleColumnBrowseResultsRenderer": { "tabs": null } }
        });
        assert!(browse_tabs(&null_tabs).is_none());

        let wrong_type_tabs = serde_json::json!({
            "contents": { "singleColumnBrowseResultsRenderer": { "tabs": "nope" } }
        });
        assert!(browse_tabs(&wrong_type_tabs).is_none());

        let null_two_column = serde_json::json!({
            "contents": { "twoColumnBrowseResultsRenderer": { "tabs": null } }
        });
        assert!(browse_tabs(&null_two_column).is_none());
    }

    #[test]
    fn browse_tabs_preserves_empty_tabs_array() {
        // Current behavior: returns Some(&[]) when tabs is an empty array.
        let value = browse_response_single_column(vec![]);
        let tabs = browse_tabs(&value).expect("expected Some for empty tabs array");
        assert!(tabs.is_empty());
    }

    #[test]
    fn flex_artist_name_prefers_artist_text_and_falls_back_to_title() {
        let prefers_artist_text = serde_json::json!({
            "title": { "runs": [{ "text": "The Song Title" }] },
            "artistText": { "runs": [{ "text": "The Real Artist" }] }
        });
        assert_eq!(
            flex_artist_name(&prefers_artist_text).as_deref(),
            Some("The Real Artist")
        );

        let fallback_to_title = serde_json::json!({
            "title": { "runs": [{ "text": "The Song Title" }] }
        });
        assert_eq!(
            flex_artist_name(&fallback_to_title).as_deref(),
            Some("The Song Title")
        );
    }

    #[test]
    fn first_run_handles_missing_key_and_malformed_runs() {
        let ok = serde_json::json!({ "title": { "runs": [{ "text": "Song" }] } });
        assert_eq!(first_run(&ok, "title").as_deref(), Some("Song"));

        let missing = serde_json::json!({});
        assert!(first_run(&missing, "title").is_none());

        let not_runs = serde_json::json!({ "title": { "runs": "nope" } });
        assert!(first_run(&not_runs, "title").is_none());

        let empty_runs = serde_json::json!({ "title": { "runs": [] } });
        assert!(first_run(&empty_runs, "title").is_none());

        let missing_text = serde_json::json!({ "title": { "runs": [{}] } });
        assert!(first_run(&missing_text, "title").is_none());
    }

    #[test]
    fn flex_column_text_handles_valid_index_invalid_index_and_missing_fields() {
        let renderer = serde_json::json!({
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": { "runs": [{ "text": "Title" }] }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": { "runs": [] }
                    }
                },
                {}
            ]
        });
        assert_eq!(flex_column_text(&renderer, 0).as_deref(), Some("Title"));
        assert!(flex_column_text(&renderer, 1).is_none());
        assert!(flex_column_text(&renderer, 2).is_none());
        assert!(flex_column_text(&renderer, 99).is_none());
        assert!(flex_column_text(&serde_json::json!({}), 0).is_none());
    }

    #[test]
    fn nested_watch_endpoint_video_id_handles_valid_overlay_and_missing_endpoint() {
        let valid = serde_json::json!({
            "overlay": {
                "musicItemThumbnailOverlayRenderer": {
                    "content": {
                        "musicPlayButtonRenderer": {
                            "playNavigationEndpoint": {
                                "watchEndpoint": { "videoId": "abc123" }
                            }
                        }
                    }
                }
            }
        });
        assert_eq!(
            nested_watch_endpoint_video_id(&valid).as_deref(),
            Some("abc123")
        );

        let missing = serde_json::json!({ "overlay": {} });
        assert!(nested_watch_endpoint_video_id(&missing).is_none());
        assert!(nested_watch_endpoint_video_id(&serde_json::json!({})).is_none());
    }

    #[test]
    fn thumbnail_from_thumbnail_field_selects_max_width_and_preserves_missing_url_behavior() {
        let renderer = serde_json::json!({
            "thumbnail": {
                "thumbnails": [
                    { "url": "small.jpg", "width": 60 },
                    { "url": "large.jpg", "width": 544 },
                    { "url": "medium.jpg", "width": 120 }
                ]
            }
        });
        assert_eq!(
            thumbnail_from_thumbnail_field(&renderer).as_deref(),
            Some("large.jpg")
        );

        // Preserves current behavior: missing url becomes Some("") when that entry is selected.
        let missing_url = serde_json::json!({
            "thumbnail": { "thumbnails": [ { "width": 544 } ] }
        });
        assert_eq!(
            thumbnail_from_thumbnail_field(&missing_url).as_deref(),
            Some("")
        );

        let no_thumbnails = serde_json::json!({ "thumbnail": { "thumbnails": [] } });
        assert!(thumbnail_from_thumbnail_field(&no_thumbnails).is_none());
    }

    #[test]
    fn thumbnail_url_falls_back_to_two_row_thumbnail() {
        let renderer = serde_json::json!({
            "thumbnailRenderer": {
                "musicThumbnailRenderer": {
                    "thumbnail": {
                        "thumbnails": [
                            { "url": "first.jpg" },
                            { "url": "last.jpg" }
                        ]
                    }
                }
            }
        });
        assert_eq!(thumbnail_url(&renderer).as_deref(), Some("last.jpg"));
    }

    #[test]
    fn parse_duration_parses_m_s_h_m_s_and_rejects_invalid_or_empty() {
        assert_eq!(parse_duration("3:45"), Some(225));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration(" 02 : 05 "), Some(125));
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("abc"), None);
        assert_eq!(parse_duration("1:2:3:4"), None);
    }

    #[test]
    fn duration_ms_preserves_current_parsed_value() {
        let renderer = serde_json::json!({
            "duration": {
                "durationText": { "simpleText": "3:45" }
            }
        });
        // Preserves current behavior: parse_duration returns seconds and duration_ms forwards it.
        assert_eq!(duration_ms(&renderer), Some(225));

        let missing = serde_json::json!({});
        assert!(duration_ms(&missing).is_none());
    }

    #[test]
    fn classify_item_song_with_watch_endpoint_is_song() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Song" }] },
            "artistText": { "runs": [{ "text": "Artist" }] },
            "navigationEndpoint": {
                "watchEndpoint": { "videoId": "VIDEO_ID" }
            }
        });
        let (id, kind) = classify_item(&renderer);
        assert_eq!(id, "VIDEO_ID");
        assert_eq!(kind, ItemKind::Song);
    }

    #[test]
    fn classify_item_song_with_only_browse_endpoint_is_album() {
        // A renderer with artistText but an MPREb_ browseId is an album,
        // not a song. Songs require watchEndpoint.videoId.
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Song" }] },
            "artistText": { "runs": [{ "text": "Artist" }] },
            "navigationEndpoint": {
                "browseEndpoint": { "browseId": "MPREb_some_album_id" }
            }
        });
        let (id, kind) = classify_item(&renderer);
        assert_eq!(id, "MPREb_some_album_id");
        assert_eq!(kind, ItemKind::Album);
    }

    #[test]
    fn classify_item_album_with_mpreb_is_album() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Album" }] },
            "navigationEndpoint": {
                "browseEndpoint": { "browseId": "MPREb_album123" }
            }
        });
        let (id, kind) = classify_item(&renderer);
        assert_eq!(id, "MPREb_album123");
        assert_eq!(kind, ItemKind::Album);
    }

    #[test]
    fn classify_item_artist_with_uc_is_artist() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Artist" }] },
            "navigationEndpoint": {
                "browseEndpoint": { "browseId": "UCartist123" }
            }
        });
        let (id, kind) = classify_item(&renderer);
        assert_eq!(id, "UCartist123");
        assert_eq!(kind, ItemKind::Artist);
    }

    #[test]
    fn classify_item_unknown_when_no_endpoint() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Something" }] }
        });
        let (id, kind) = classify_item(&renderer);
        assert!(id.is_empty());
        assert_eq!(kind, ItemKind::Unknown);
    }

    #[test]
    fn classify_item_song_wins_over_album_browse_id() {
        // If a renderer has both watchEndpoint (song) and browseEndpoint
        // (album), the song classification takes priority.
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Song" }] },
            "artistText": { "runs": [{ "text": "Artist" }] },
            "navigationEndpoint": {
                "watchEndpoint": { "videoId": "VIDEO_ID" },
                "browseEndpoint": { "browseId": "MPREb_album123" }
            }
        });
        let (id, kind) = classify_item(&renderer);
        assert_eq!(id, "VIDEO_ID");
        assert_eq!(kind, ItemKind::Song);
    }

    #[test]
    fn classify_item_artist_prefixes_mpla_and_mply() {
        for (id, expected) in [
            ("MPLAartist", ItemKind::Artist),
            ("MPLYartist", ItemKind::Artist),
        ] {
            let renderer = serde_json::json!({
                "navigationEndpoint": { "browseEndpoint": { "browseId": id } }
            });
            let (out_id, kind) = classify_item(&renderer);
            assert_eq!(out_id, id);
            assert_eq!(kind, expected);
        }
    }

    #[test]
    fn classify_item_recognized_playlist_prefixes_and_unknown_browse_id() {
        for id in ["VLRDCLAK5uy_playlist", "VLPLplaylist", "MPSPPLplaylist"] {
            let renderer = serde_json::json!({
                "navigationEndpoint": { "browseEndpoint": { "browseId": id } }
            });
            let (out_id, kind) = classify_item(&renderer);
            assert_eq!(out_id, id);
            assert_eq!(kind, ItemKind::Playlist);
        }

        let unknown = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "SOMETHINGELSE" } }
        });
        let (out_id, kind) = classify_item(&unknown);
        assert!(out_id.is_empty());
        assert_eq!(kind, ItemKind::Unknown);
    }

    fn renderer_with_artist_column(label: &str, browse_id: Option<&str>) -> serde_json::Value {
        let mut nav = serde_json::Map::new();
        if let Some(id) = browse_id {
            nav.insert(
                "browseEndpoint".to_string(),
                serde_json::json!({ "browseId": id }),
            );
        }
        serde_json::json!({
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": label }] },
                        "navigationEndpoint": nav
                    }
                }
            ]
        })
    }

    fn renderer_with_album_column(label: &str, browse_id: Option<&str>) -> serde_json::Value {
        renderer_with_artist_column(label, browse_id)
    }

    #[test]
    fn flex_artist_ref_accepts_each_prefix() {
        for id in ["UC123", "MPLA123", "MPLY123"] {
            let renderer = renderer_with_artist_column("Artist", Some(id));
            let r = flex_artist_ref(&renderer).expect("expected artist ref");
            assert_eq!(r.provider, ProviderId::YouTubeMusic);
            assert_eq!(r.id, id);
        }
    }

    #[test]
    fn flex_album_ref_accepts_mpreb() {
        let renderer = renderer_with_album_column("Album", Some("MPREb_123"));
        let r = flex_album_ref(&renderer).expect("expected album ref");
        assert_eq!(r.provider, ProviderId::YouTubeMusic);
        assert_eq!(r.id, "MPREb_123");
    }

    #[test]
    fn flex_refs_reject_invalid_prefixes_and_missing_fields() {
        let bad_artist = renderer_with_artist_column("Artist", Some("MPREb_not_artist"));
        assert!(flex_artist_ref(&bad_artist).is_none());
        let bad_album = renderer_with_album_column("Album", Some("UC_not_album"));
        assert!(flex_album_ref(&bad_album).is_none());

        let missing_label = serde_json::json!({
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Other" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UC123" } }
                    }
                }
            ]
        });
        assert!(flex_artist_ref(&missing_label).is_none());
        assert!(flex_album_ref(&missing_label).is_none());

        let missing_browse = serde_json::json!({
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Artist" }] },
                        "navigationEndpoint": {}
                    }
                }
            ]
        });
        assert!(flex_artist_ref(&missing_browse).is_none());

        let missing_id = serde_json::json!({
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Album" }] },
                        "navigationEndpoint": { "browseEndpoint": {} }
                    }
                }
            ]
        });
        assert!(flex_album_ref(&missing_id).is_none());
    }

    fn renderer_with_artist_credit_runs(runs: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": { "runs": [{ "text": "Track Title" }] }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": { "runs": runs }
                    }
                }
            ]
        })
    }

    #[test]
    fn flex_artist_name_joins_two_artist_runs_preserving_separator() {
        // Rebel-like: "EsDeeKid & Rico Ace"
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            {
                "text": "EsDeeKid",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCESDEE" } }
            },
            { "text": " & " },
            {
                "text": "Rico Ace",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCRICO" } }
            }
        ]));
        assert_eq!(
            flex_artist_name(&renderer).as_deref(),
            Some("EsDeeKid & Rico Ace")
        );
        let r = flex_artist_ref(&renderer).expect("expected primary artist ref");
        assert_eq!(r.provider, ProviderId::YouTubeMusic);
        assert_eq!(r.id, "UCESDEE");
    }

    #[test]
    fn flex_artist_name_joins_three_artist_runs_preserving_separators() {
        // Rebel-like: "EsDeeKid, Fakemink & Rico Ace"
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            {
                "text": "EsDeeKid",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCESDEE" } }
            },
            { "text": ", " },
            {
                "text": "Fakemink",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCFAKE" } }
            },
            { "text": " & " },
            {
                "text": "Rico Ace",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCRICO" } }
            }
        ]));
        assert_eq!(
            flex_artist_name(&renderer).as_deref(),
            Some("EsDeeKid, Fakemink & Rico Ace")
        );
        let r = flex_artist_ref(&renderer).expect("expected primary artist ref");
        assert_eq!(r.provider, ProviderId::YouTubeMusic);
        assert_eq!(r.id, "UCESDEE");
    }

    #[test]
    fn flex_artist_name_single_artist_credit_from_runs() {
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            {
                "text": "EsDeeKid",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCESDEE" } }
            }
        ]));
        assert_eq!(flex_artist_name(&renderer).as_deref(), Some("EsDeeKid"));
        let r = flex_artist_ref(&renderer).expect("expected artist ref");
        assert_eq!(r.id, "UCESDEE");
    }

    #[test]
    fn flex_artist_ref_uses_first_valid_ref_in_display_order_across_runs() {
        // First run has unrelated browse endpoint, second has valid artist ref.
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            {
                "text": "Someone",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_not_artist" } }
            },
            { "text": " & " },
            {
                "text": "Real Artist",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCREAL" } }
            }
        ]));
        assert_eq!(
            flex_artist_name(&renderer).as_deref(),
            Some("Someone & Real Artist")
        );
        let r =
            flex_artist_ref(&renderer).expect("expected first valid artist ref in display order");
        assert_eq!(r.provider, ProviderId::YouTubeMusic);
        assert_eq!(r.id, "UCREAL");
    }

    #[test]
    fn flex_artist_ref_none_when_no_artist_reference_available() {
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            { "text": "Pumpkindoodle" },
            { "text": " & " },
            { "text": "Yeat Leaked" }
        ]));
        // Twizzle Bizzle-like full credit preserved; no refs.
        assert_eq!(
            flex_artist_name(&renderer).as_deref(),
            Some("Pumpkindoodle & Yeat Leaked")
        );
        assert!(flex_artist_ref(&renderer).is_none());
    }

    #[test]
    fn flex_artist_ref_rejects_unrelated_browse_endpoint_in_runs() {
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            {
                "text": "Artist Name",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "VLOLAK5uy_unrelated" } }
            }
        ]));
        assert_eq!(flex_artist_name(&renderer).as_deref(), Some("Artist Name"));
        assert!(flex_artist_ref(&renderer).is_none());
    }

    #[test]
    fn labeled_artist_reference_takes_precedence_over_artist_text_runs() {
        let renderer = serde_json::json!({
            "artistText": {
                "runs": [
                    {
                        "text": "Run Artist",
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UCRUN" } }
                    }
                ]
            },
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": { "runs": [{ "text": "Track Title" }] }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Artist" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UCPRIMARY" } }
                    }
                }
            ]
        });
        assert_eq!(flex_artist_name(&renderer).as_deref(), Some("Run Artist"));
        let r = flex_artist_ref(&renderer).expect("expected labeled artist ref");
        assert_eq!(r.provider, ProviderId::YouTubeMusic);
        assert_eq!(r.id, "UCPRIMARY");
    }

    #[test]
    fn flex_artist_credits_two_artists_preserve_names_refs_and_separator() {
        // Rebel-like: "EsDeeKid & Rico Ace"
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            {
                "text": "EsDeeKid",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCESDEE" } }
            },
            { "text": " & " },
            {
                "text": "Rico Ace",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCRICO" } }
            }
        ]));
        let credits = flex_artist_credits(&renderer).expect("expected credits");
        assert_eq!(credits.len(), 3);
        assert_eq!(credits[0].text, "EsDeeKid");
        assert_eq!(
            credits[0].artist_ref.as_ref().map(|r| r.id.as_str()),
            Some("UCESDEE")
        );
        assert_eq!(credits[1].text, " & ");
        assert!(credits[1].artist_ref.is_none());
        assert_eq!(credits[2].text, "Rico Ace");
        assert_eq!(
            credits[2].artist_ref.as_ref().map(|r| r.id.as_str()),
            Some("UCRICO")
        );
        assert_eq!(
            credits[0].artist_ref.as_ref().map(|r| r.provider),
            Some(ProviderId::YouTubeMusic)
        );
    }

    #[test]
    fn flex_artist_credits_three_artists_preserve_names_refs_and_separators() {
        // Rebel-like: "EsDeeKid, Fakemink & Rico Ace"
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            {
                "text": "EsDeeKid",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCESDEE" } }
            },
            { "text": ", " },
            {
                "text": "Fakemink",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCFAKE" } }
            },
            { "text": " & " },
            {
                "text": "Rico Ace",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCRICO" } }
            }
        ]));
        let credits = flex_artist_credits(&renderer).expect("expected credits");
        assert_eq!(credits.len(), 5);
        assert_eq!(credits[0].text, "EsDeeKid");
        assert_eq!(
            credits[0].artist_ref.as_ref().map(|r| r.id.as_str()),
            Some("UCESDEE")
        );
        assert_eq!(credits[1].text, ", ");
        assert!(credits[1].artist_ref.is_none());
        assert_eq!(credits[2].text, "Fakemink");
        assert_eq!(
            credits[2].artist_ref.as_ref().map(|r| r.id.as_str()),
            Some("UCFAKE")
        );
        assert_eq!(credits[3].text, " & ");
        assert!(credits[3].artist_ref.is_none());
        assert_eq!(credits[4].text, "Rico Ace");
        assert_eq!(
            credits[4].artist_ref.as_ref().map(|r| r.id.as_str()),
            Some("UCRICO")
        );
    }

    #[test]
    fn flex_artist_credits_missing_and_unrelated_refs_remain_visible_non_clickable() {
        // Twizzle-like credit + one unrelated endpoint: text preserved, no valid refs.
        let renderer = renderer_with_artist_credit_runs(serde_json::json!([
            {
                "text": "Pumpkindoodle",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "VLOLAK5uy_unrelated" } }
            },
            { "text": " & " },
            { "text": "Yeat Leaked" }
        ]));
        let credits = flex_artist_credits(&renderer).expect("expected credits");
        assert_eq!(credits.len(), 3);
        assert_eq!(credits[0].text, "Pumpkindoodle");
        assert!(credits[0].artist_ref.is_none());
        assert_eq!(credits[1].text, " & ");
        assert!(credits[1].artist_ref.is_none());
        assert_eq!(credits[2].text, "Yeat Leaked");
        assert!(credits[2].artist_ref.is_none());
    }

    fn song_renderer_full(
        video_id: &str,
        title: &str,
        artist: &str,
        artist_id: &str,
        album: &str,
        album_id: &str,
        duration: &str,
        thumb: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": video_id } },
            "title": { "runs": [{ "text": title }] },
            "artistText": { "runs": [{ "text": artist }] },
            "albumTitleText": { "runs": [{ "text": album }] },
            "duration": { "durationText": { "simpleText": duration } },
            "thumbnail": {
                "thumbnails": [
                    { "url": thumb, "width": 120 },
                    { "url": format!("{thumb}?w=544"), "width": 544 }
                ]
            },
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "text": { "runs": [{ "text": title }] },
                        "title": { "runs": [{ "text": "Title" }] }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Artist" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": artist_id } }
                    }
                },
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Album" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": album_id } }
                    }
                }
            ]
        })
    }

    #[test]
    fn map_song_preserves_artist_and_album_refs_from_the_response() {
        let renderer = song_renderer_full(
            "v1",
            "Song 1",
            "Artist 1",
            "UC123",
            "Album 1",
            "MPREb_456",
            "3:45",
            "https://img/1.jpg",
        );
        let track = map_song(&renderer, "Song 1").expect("expected a parsed track");
        assert_eq!(track.provider, ProviderId::YouTubeMusic);
        assert_eq!(track.provider_id, "v1");
        assert_eq!(track.key, "youtubemusic:v1");
        assert_eq!(track.title, "Song 1");
        assert_eq!(track.artist_name.as_deref(), Some("Artist 1"));
        assert_eq!(track.album_title.as_deref(), Some("Album 1"));
        assert_eq!(
            track.artist_ref,
            Some(EntityRef {
                provider: ProviderId::YouTubeMusic,
                id: "UC123".to_string()
            })
        );
        assert_eq!(
            track.album_ref,
            Some(EntityRef {
                provider: ProviderId::YouTubeMusic,
                id: "MPREb_456".to_string()
            })
        );
    }

    #[test]
    fn map_song_ignores_browse_ids_that_are_not_artist_or_album() {
        let renderer = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": "v1" } },
            "title": { "runs": [{ "text": "Song" }] },
            "flexColumns": [
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Artist" }] },
                        "navigationEndpoint": {
                            "browseEndpoint": { "browseId": "not-a-browse-id" }
                        }
                    }
                },
                {},
                {
                    "musicResponsiveListItemFlexColumnRenderer": {
                        "title": { "runs": [{ "text": "Album" }] },
                        "navigationEndpoint": {
                            "browseEndpoint": { "browseId": "not-album" }
                        }
                    }
                }
            ]
        });
        let track = map_song(&renderer, "Song").expect("expected a parsed track");
        assert!(track.artist_ref.is_none());
        assert!(track.album_ref.is_none());
    }

    #[test]
    fn map_song_returns_none_without_a_video_id() {
        let renderer = serde_json::json!({
            "title": { "runs": [{ "text": "Song" }] }
        });
        assert!(map_song(&renderer, "Song").is_none());
    }

    #[test]
    fn map_song_minimal_and_fixed_fields() {
        let renderer = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": "vid" } }
        });
        let track = map_song(&renderer, "Fallback Title").expect("track");
        assert_eq!(track.key, "youtubemusic:vid");
        assert_eq!(track.provider, ProviderId::YouTubeMusic);
        assert_eq!(track.provider_id, "vid");
        assert_eq!(track.title, "Fallback Title");
        assert!(track.artist_name.is_none());
        assert!(track.artist_ref.is_none());
        assert!(track.album_title.is_none());
        assert!(track.album_ref.is_none());
        assert_eq!(track.duration_ms, 0);
        assert!(track.artwork_url.is_none());
        assert!(track.release_date.is_none());
        assert!(!track.explicit);
        assert_eq!(
            track.external_url.as_deref(),
            Some("https://music.youtube.com/watch?v=vid")
        );
        assert!(track.license.is_none());
        assert!(track.license_url.is_none());
        assert!(track.isrc.is_none());
        assert!(track.musicbrainz_id.is_none());
        assert_eq!(track.playback, Playback::full());
    }

    #[test]
    fn map_song_full_metadata_fields_and_duration_seconds_quirk() {
        let renderer = song_renderer_full(
            "v2",
            "T",
            "A",
            "UCx",
            "Alb",
            "MPREb_x",
            "1:02:03",
            "https://img/2.jpg",
        );
        let track = map_song(&renderer, "ignored").expect("track");
        assert_eq!(track.title, "T");
        assert_eq!(track.artist_name.as_deref(), Some("A"));
        assert_eq!(track.album_title.as_deref(), Some("Alb"));
        assert_eq!(
            track.artist_ref.as_ref().map(|r| r.id.as_str()),
            Some("UCx")
        );
        assert_eq!(
            track.album_ref.as_ref().map(|r| r.id.as_str()),
            Some("MPREb_x")
        );
        // Existing behavior: parse_duration returns seconds and duration_ms forwards it.
        assert_eq!(track.duration_ms, 3723);
        assert_eq!(
            track.artwork_url.as_deref(),
            Some("https://img/2.jpg?w=544")
        );
        assert_eq!(
            track.external_url.as_deref(),
            Some("https://music.youtube.com/watch?v=v2")
        );
        assert_eq!(track.playback, Playback::full());
    }

    #[test]
    fn map_song_video_id_precedence_and_fallbacks() {
        let top = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": "top" } },
            "flexColumns": [{
                "musicResponsiveListItemFlexColumnRenderer": {
                    "navigationEndpoint": { "watchEndpoint": { "videoId": "flex" } }
                }
            }]
        });
        assert_eq!(map_song(&top, "t").unwrap().provider_id, "top");

        let flex = serde_json::json!({
            "flexColumns": [{
                "musicResponsiveListItemFlexColumnRenderer": {
                    "navigationEndpoint": { "watchEndpoint": { "videoId": "flex" } }
                }
            }]
        });
        assert_eq!(map_song(&flex, "t").unwrap().provider_id, "flex");

        let nested = serde_json::json!({
            "overlay": {
                "musicItemThumbnailOverlayRenderer": {
                    "content": {
                        "musicPlayButtonRenderer": {
                            "playNavigationEndpoint": { "watchEndpoint": { "videoId": "nest" } }
                        }
                    }
                }
            }
        });
        assert_eq!(map_song(&nested, "t").unwrap().provider_id, "nest");
    }

    #[test]
    fn map_song_title_and_artist_fallbacks() {
        let title_flex = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": "v" } },
            "flexColumns": [{ "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Flex Title" }] } } }]
        });
        assert_eq!(map_song(&title_flex, "param").unwrap().title, "Flex Title");

        let title_param =
            serde_json::json!({ "navigationEndpoint": { "watchEndpoint": { "videoId": "v" } } });
        assert_eq!(map_song(&title_param, "param").unwrap().title, "param");

        let artist_flex = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": "v" } },
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "t" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Flex Artist" }] } } }
            ]
        });
        assert_eq!(
            map_song(&artist_flex, "t").unwrap().artist_name.as_deref(),
            Some("Flex Artist")
        );

        // flex_artist_name falls back to top-level title when artistText/flex name sources are absent.
        let fallback_to_title = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": "v" } },
            "title": { "runs": [{ "text": "Title Fallback" }] }
        });
        assert_eq!(
            map_song(&fallback_to_title, "t")
                .unwrap()
                .artist_name
                .as_deref(),
            Some("Title Fallback")
        );
    }

    #[test]
    fn map_song_missing_duration_and_artwork_and_malformed() {
        let bad_duration = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": "v" } },
            "duration": { "durationText": { "simpleText": "bad" } }
        });
        let track = map_song(&bad_duration, "t").unwrap();
        assert_eq!(track.duration_ms, 0);
        assert!(track.artwork_url.is_none());

        // Malformed/wrong-typed endpoint and title structures: no usable video id.
        let wrong_types = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": 123 } },
            "title": { "runs": "nope" }
        });
        assert!(map_song(&wrong_types, "t").is_none());
    }

    #[test]
    fn map_artist_valid_fallbacks_and_fixed_fields() {
        let renderer = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "UC1" } },
            "title": { "runs": [{ "text": "Artist Name" }] },
            "thumbnail": { "thumbnails": [{ "url": "https://img/a.jpg", "width": 200 }] }
        });
        let artist = map_artist(&renderer, "fallback").expect("artist");
        assert_eq!(artist.key, "youtubemusic:UC1");
        assert_eq!(artist.provider, ProviderId::YouTubeMusic);
        assert_eq!(artist.provider_id, "UC1");
        assert_eq!(artist.name, "Artist Name");
        assert_eq!(artist.image_url.as_deref(), Some("https://img/a.jpg"));
        assert!(artist.followers.is_none());
        assert!(artist.album_count.is_none());
        assert_eq!(
            artist.external_url.as_deref(),
            Some("https://music.youtube.com/channel/UC1")
        );
        assert_eq!(artist.playback, PlaybackKind::Full);
    }

    #[test]
    fn map_artist_browse_fallback_name_chain_and_missing() {
        // Need flexColumns[0] text for name fallback when title missing; construct properly
        let flex_id = serde_json::json!({
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Flex Name" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "navigationEndpoint": { "browseEndpoint": { "browseId": "UCflex" } } } }
            ]
        });
        let artist = map_artist(&flex_id, "param").expect("artist");
        assert_eq!(artist.provider_id, "UCflex");
        assert_eq!(artist.name, "Flex Name");

        let param_name = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "UC2" } }
        });
        assert_eq!(map_artist(&param_name, "param").unwrap().name, "param");

        assert!(map_artist(
            &serde_json::json!({ "title": { "runs": [{ "text": "x" }] } }),
            "x"
        )
        .is_none());
        assert!(map_artist(
            &serde_json::json!({ "navigationEndpoint": { "browseEndpoint": { "browseId": 5 } } }),
            "x"
        )
        .is_none());
    }

    #[test]
    fn map_album_valid_fallbacks_and_fixed_fields() {
        let renderer = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_1" } },
            "title": { "runs": [{ "text": "Album Title" }] },
            "thumbnail": { "thumbnails": [{ "url": "https://img/al.jpg", "width": 300 }] },
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Album Title" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Album Artist" }] } } }
            ]
        });
        let album = map_album(&renderer, "fallback").expect("album");
        assert_eq!(album.key, "youtubemusic:MPREb_1");
        assert_eq!(album.provider, ProviderId::YouTubeMusic);
        assert_eq!(album.provider_id, "MPREb_1");
        assert_eq!(album.title, "Album Title");
        assert_eq!(album.artist_name.as_deref(), Some("Album Artist"));
        assert!(album.artist_ref.is_none());
        assert_eq!(album.artwork_url.as_deref(), Some("https://img/al.jpg"));
        assert!(album.release_date.is_none());
        assert!(album.track_count.is_none());
        assert_eq!(
            album.external_url.as_deref(),
            Some("https://music.youtube.com/browse/MPREb_1")
        );
        assert!(album.license.is_none());
        assert_eq!(album.playback, PlaybackKind::Full);
    }

    #[test]
    fn map_album_browse_fallback_title_chain_and_missing() {
        let flex_id = serde_json::json!({
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Flex Album" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_flex" } } } }
            ]
        });
        let album = map_album(&flex_id, "param").expect("album");
        assert_eq!(album.provider_id, "MPREb_flex");
        assert_eq!(album.title, "Flex Album");

        let param_title = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_2" } }
        });
        assert_eq!(map_album(&param_title, "param").unwrap().title, "param");
        assert!(map_album(&param_title, "param")
            .unwrap()
            .artist_name
            .is_none());

        assert!(map_album(
            &serde_json::json!({ "title": { "runs": [{ "text": "x" }] } }),
            "x"
        )
        .is_none());
        assert!(map_album(
            &serde_json::json!({ "navigationEndpoint": { "browseEndpoint": {} } }),
            "x"
        )
        .is_none());
    }

    #[test]
    fn process_search_item_song_album_artist_and_unsupported() {
        let song = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": "vid1" } },
            "title": { "runs": [{ "text": "Song Title" }] }
        });
        let album = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_album" } },
            "title": { "runs": [{ "text": "Album Title" }] }
        });
        let artist = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "UCartist" } },
            "title": { "runs": [{ "text": "Artist Title" }] }
        });
        let unsupported = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "SOMETHINGELSE" } },
            "title": { "runs": [{ "text": "X" }] }
        });

        let mut tracks = Vec::new();
        let mut artists = Vec::new();
        let mut albums = Vec::new();
        process_search_item(&song, &mut tracks, &mut artists, &mut albums);
        process_search_item(&album, &mut tracks, &mut artists, &mut albums);
        process_search_item(&artist, &mut tracks, &mut artists, &mut albums);
        process_search_item(&unsupported, &mut tracks, &mut artists, &mut albums);

        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].provider_id, "vid1");
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].provider_id, "MPREb_album");
        assert_eq!(artists.len(), 1);
        assert_eq!(artists[0].provider_id, "UCartist");
    }

    #[test]
    fn process_search_item_detects_song_from_nested_overlay_or_flex_watch_endpoint() {
        let nested_overlay = serde_json::json!({
            "overlay": {
                "musicItemThumbnailOverlayRenderer": {
                    "content": {
                        "musicPlayButtonRenderer": {
                            "playNavigationEndpoint": { "watchEndpoint": { "videoId": "nest_song" } }
                        }
                    }
                }
            },
            "title": { "runs": [{ "text": "Nested Song" }] }
        });
        let flex_watch = serde_json::json!({
            "flexColumns": [{
                "musicResponsiveListItemFlexColumnRenderer": {
                    "navigationEndpoint": { "watchEndpoint": { "videoId": "flex_song" } }
                }
            }],
            "title": { "runs": [{ "text": "Flex Song" }] }
        });
        let mut tracks = Vec::new();
        let mut artists = Vec::new();
        let mut albums = Vec::new();
        process_search_item(&nested_overlay, &mut tracks, &mut artists, &mut albums);
        process_search_item(&flex_watch, &mut tracks, &mut artists, &mut albums);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].provider_id, "nest_song");
        assert_eq!(tracks[1].provider_id, "flex_song");
        assert!(artists.is_empty());
        assert!(albums.is_empty());
    }

    #[test]
    fn thumbnail_url_supports_thumbnail_music_thumbnail_renderer_container() {
        let renderer = serde_json::json!({
            "thumbnail": {
                "musicThumbnailRenderer": {
                    "thumbnail": {
                        "thumbnails": [
                            { "url": "https://img/small.jpg", "width": 120 },
                            { "url": "https://img/large.jpg", "width": 544 }
                        ]
                    }
                }
            }
        });
        assert_eq!(
            thumbnail_url(&renderer).as_deref(),
            Some("https://img/large.jpg")
        );
    }

    #[test]
    fn process_search_item_song_branch_prevents_fallthrough() {
        // Has top-level watchEndpoint.videoId as string: song branch is taken and always returns,
        // so browse/album/artist classification must not run even when a valid album browseId exists.
        // (map_song cannot return None when this song-branch condition is true, given preserved logic.)
        let renderer = serde_json::json!({
            "navigationEndpoint": {
                "watchEndpoint": { "videoId": "vid_song" },
                "browseEndpoint": { "browseId": "MPREb_should_not_map" }
            },
            "title": { "runs": [{ "text": "T" }] }
        });
        let mut tracks = Vec::new();
        let mut artists = Vec::new();
        let mut albums = Vec::new();
        process_search_item(&renderer, &mut tracks, &mut artists, &mut albums);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].provider_id, "vid_song");
        assert!(artists.is_empty());
        assert!(albums.is_empty());

        // Non-string watchEndpoint.videoId does not satisfy the song-branch condition, so processing
        // falls through to browse classification as per current inline logic.
        let non_string_video_id = serde_json::json!({
            "navigationEndpoint": {
                "watchEndpoint": { "videoId": 123 },
                "browseEndpoint": { "browseId": "MPREb_fallthrough_album" }
            },
            "title": { "runs": [{ "text": "A" }] }
        });
        let mut tracks = Vec::new();
        let mut artists = Vec::new();
        let mut albums = Vec::new();
        process_search_item(&non_string_video_id, &mut tracks, &mut artists, &mut albums);
        assert!(tracks.is_empty());
        assert!(artists.is_empty());
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].provider_id, "MPREb_fallthrough_album");
    }

    #[test]
    fn process_search_item_artist_prefixes_and_playlist_ignored() {
        for id in ["UCa", "MPLA1", "MPLY1"] {
            let renderer = serde_json::json!({
                "navigationEndpoint": { "browseEndpoint": { "browseId": id } },
                "title": { "runs": [{ "text": "N" }] }
            });
            let mut tracks = Vec::new();
            let mut artists = Vec::new();
            let mut albums = Vec::new();
            process_search_item(&renderer, &mut tracks, &mut artists, &mut albums);
            assert_eq!(artists.len(), 1, "expected artist for {id}");
            assert_eq!(artists[0].provider_id, id);
        }

        for id in ["VLRDCLAK5uy_x", "VLPLx", "MPSPPLx"] {
            let renderer = serde_json::json!({
                "navigationEndpoint": { "browseEndpoint": { "browseId": id } },
                "title": { "runs": [{ "text": "P" }] }
            });
            let mut tracks = Vec::new();
            let mut artists = Vec::new();
            let mut albums = Vec::new();
            process_search_item(&renderer, &mut tracks, &mut artists, &mut albums);
            assert!(
                tracks.is_empty() && artists.is_empty() && albums.is_empty(),
                "playlist-like {id} should be ignored"
            );
        }
    }

    #[test]
    fn process_search_item_missing_malformed_endpoints_and_title_fallback() {
        let missing = serde_json::json!({ "foo": "bar" });
        let malformed_nav = serde_json::json!({ "navigationEndpoint": "nope" });
        let non_string_ids =
            serde_json::json!({ "navigationEndpoint": { "browseEndpoint": { "browseId": 5 } } });
        let no_title_album = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_99" } }
        });

        let mut tracks = Vec::new();
        let mut artists = Vec::new();
        let mut albums = Vec::new();
        process_search_item(&missing, &mut tracks, &mut artists, &mut albums);
        process_search_item(&malformed_nav, &mut tracks, &mut artists, &mut albums);
        process_search_item(&non_string_ids, &mut tracks, &mut artists, &mut albums);
        process_search_item(&no_title_album, &mut tracks, &mut artists, &mut albums);

        assert!(tracks.is_empty());
        assert!(artists.is_empty());
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].title, "Unknown");
        assert_eq!(albums[0].provider_id, "MPREb_99");
    }

    #[test]
    fn process_search_items_wrappers_order_mixed_empty_duplicates_and_append() {
        let song = |id: &str| {
            serde_json::json!({
                "musicResponsiveListItemRenderer": {
                    "navigationEndpoint": { "watchEndpoint": { "videoId": id } },
                    "title": { "runs": [{ "text": id }] }
                }
            })
        };
        let album = |id: &str| {
            serde_json::json!({
                "musicTwoRowItemRenderer": {
                    "navigationEndpoint": { "browseEndpoint": { "browseId": id } },
                    "title": { "runs": [{ "text": id }] }
                }
            })
        };
        let artist = |id: &str| {
            serde_json::json!({
                "musicResponsiveListItemRenderer": {
                    "navigationEndpoint": { "browseEndpoint": { "browseId": id } },
                    "title": { "runs": [{ "text": id }] }
                }
            })
        };
        let items = vec![
            song("s1"),
            serde_json::json!({ "noRenderer": true }),
            album("MPREb_a1"),
            artist("UC_a1"),
            song("s2"),
            song("s1"), // duplicate retained
        ];

        let mut tracks = vec![CatalogTrack {
            key: "pre:t".to_string(),
            provider: ProviderId::YouTubeMusic,
            provider_id: "pre".to_string(),
            title: "pre".to_string(),
            artist_name: None,
            artist_ref: None,
            artist_credits: None,
            album_title: None,
            album_ref: None,
            duration_ms: 0,
            artwork_url: None,
            release_date: None,
            explicit: false,
            external_url: None,
            license: None,
            license_url: None,
            isrc: None,
            musicbrainz_id: None,
            playback: Playback::full(),
        }];
        let mut artists_v: Vec<CatalogArtist> = Vec::new();
        let mut albums_v: Vec<CatalogAlbum> = Vec::new();

        process_search_items(&[], &mut tracks, &mut artists_v, &mut albums_v);
        assert_eq!(tracks.len(), 1, "empty input must not change outputs");

        process_search_items(&items, &mut tracks, &mut artists_v, &mut albums_v);

        assert_eq!(
            tracks
                .iter()
                .map(|t| t.provider_id.as_str())
                .collect::<Vec<_>>(),
            vec!["pre", "s1", "s2", "s1"]
        );
        assert_eq!(
            albums_v
                .iter()
                .map(|a| a.provider_id.as_str())
                .collect::<Vec<_>>(),
            vec!["MPREb_a1"]
        );
        assert_eq!(
            artists_v
                .iter()
                .map(|a| a.provider_id.as_str())
                .collect::<Vec<_>>(),
            vec!["UC_a1"]
        );
    }

    fn home_test_response(tabs: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": tabs
                }
            }
        })
    }

    fn home_tab_with_sections(sections: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "tabRenderer": {
                "content": {
                    "sectionListRenderer": {
                        "contents": sections
                    }
                }
            }
        })
    }

    fn song_item(id: &str, title: Option<&str>, wrapper: &str) -> serde_json::Value {
        let mut renderer = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": id } }
        });
        if let Some(t) = title {
            renderer["title"] = serde_json::json!({ "runs": [{ "text": t }] });
        }
        serde_json::json!({ wrapper: renderer })
    }

    fn artist_item(id: &str, title: Option<&str>, wrapper: &str) -> serde_json::Value {
        let mut renderer = serde_json::json!({
            "navigationEndpoint": { "browseEndpoint": { "browseId": id } }
        });
        if let Some(t) = title {
            renderer["title"] = serde_json::json!({ "runs": [{ "text": t }] });
        }
        serde_json::json!({ wrapper: renderer })
    }

    fn album_item(id: &str, title: Option<&str>, wrapper: &str) -> serde_json::Value {
        artist_item(id, title, wrapper)
    }

    #[test]
    fn parse_home_sections_valid_single_column_multiple_shelves_order_and_types() {
        let shelf1 = serde_json::json!({
            "musicShelfRenderer": {
                "title": { "runs": [{ "text": "Shelf 1" }] },
                "contents": [
                    song_item("s1", Some("Song 1"), "musicResponsiveListItemRenderer"),
                    album_item("MPREb_a1", Some("Album 1"), "musicTwoRowItemRenderer")
                ]
            }
        });
        let shelf2 = serde_json::json!({
            "musicCarouselShelfRenderer": {
                "contents": [
                    artist_item("UC_art1", Some("Artist 1"), "musicResponsiveListItemRenderer")
                ]
            }
        });
        let value = home_test_response(vec![home_tab_with_sections(vec![shelf1, shelf2])]);
        let parsed = parse_home_sections(&value);

        assert_eq!(parsed.sections.len(), 2);
        assert_eq!(parsed.sections[0].title, "Shelf 1");
        assert_eq!(parsed.sections[0].items.len(), 2);
        assert!(matches!(parsed.sections[0].items[0], HomeItem::Track(_)));
        assert!(matches!(parsed.sections[0].items[1], HomeItem::Album(_)));
        assert_eq!(parsed.sections[1].title, "Recommended");
        assert_eq!(parsed.sections[1].items.len(), 1);
        assert!(matches!(parsed.sections[1].items[0], HomeItem::Artist(_)));

        assert_eq!(parsed.shelf_diagnostics.len(), 2);
        assert_eq!(
            parsed.shelf_diagnostics[0],
            HomeShelfDiagnostics {
                title: "Shelf 1".into(),
                classified: 2,
                mapped: 2,
                discarded: 0
            }
        );
        assert_eq!(
            parsed.shelf_diagnostics[1],
            HomeShelfDiagnostics {
                title: "Recommended".into(),
                classified: 1,
                mapped: 1,
                discarded: 0
            }
        );
    }

    #[test]
    fn parse_home_sections_fallback_titles_discard_counters_and_empty_shelf_retained_in_diagnostics(
    ) {
        let shelf = serde_json::json!({
            "musicShelfRenderer": {
                "title": { "runs": [{ "text": "Mixed" }] },
                "contents": [
                    song_item("s2", None, "musicResponsiveListItemRenderer"),
                    artist_item("UC_art2", None, "musicTwoRowItemRenderer"),
                    album_item("MPREb_a2", None, "musicResponsiveListItemRenderer"),
                    artist_item("VLRDCLAK5uy_p1", Some("P"), "musicResponsiveListItemRenderer"),
                    artist_item("SOMETHING", Some("X"), "musicResponsiveListItemRenderer"),
                    { "musicResponsiveListItemRenderer": { "title": { "runs": [{ "text": "NoId" }] } } },
                    { "someOtherRenderer": { "foo": "bar" } }
                ]
            }
        });
        let empty_shelf = serde_json::json!({
            "musicCarouselShelfRenderer": {
                "title": { "runs": [{ "text": "Empty" }] },
                "contents": [
                    artist_item("VLRDCLAK5uy_p2", Some("P"), "musicResponsiveListItemRenderer")
                ]
            }
        });
        let value = home_test_response(vec![home_tab_with_sections(vec![shelf, empty_shelf])]);
        let parsed = parse_home_sections(&value);

        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.sections[0].title, "Mixed");
        assert_eq!(parsed.sections[0].items.len(), 3);
        match &parsed.sections[0].items[0] {
            HomeItem::Track(t) => assert_eq!(t.title, "Unknown"),
            _ => panic!("expected track"),
        }
        match &parsed.sections[0].items[1] {
            HomeItem::Artist(a) => assert_eq!(a.name, "Unknown Artist"),
            _ => panic!("expected artist"),
        }
        match &parsed.sections[0].items[2] {
            HomeItem::Album(a) => assert_eq!(a.title, "Unknown Album"),
            _ => panic!("expected album"),
        }

        assert_eq!(parsed.shelf_diagnostics.len(), 2);
        assert_eq!(
            parsed.shelf_diagnostics[0],
            HomeShelfDiagnostics {
                title: "Mixed".into(),
                classified: 6,
                mapped: 3,
                discarded: 3
            }
        );
        assert_eq!(
            parsed.shelf_diagnostics[1],
            HomeShelfDiagnostics {
                title: "Empty".into(),
                classified: 1,
                mapped: 0,
                discarded: 1
            }
        );
    }

    #[test]
    fn parse_home_sections_mapper_failure_discarded_duplicates_and_order_preserved() {
        let shelf = serde_json::json!({
            "musicShelfRenderer": {
                "title": { "runs": [{ "text": "Dupes" }] },
                "contents": [
                    song_item("dup", Some("One"), "musicResponsiveListItemRenderer"),
                    song_item("dup", Some("Two"), "musicTwoRowItemRenderer"),
                    { "musicResponsiveListItemRenderer": { "navigationEndpoint": { "watchEndpoint": { "videoId": 123 } } } }
                ]
            }
        });
        let value = home_test_response(vec![home_tab_with_sections(vec![shelf])]);
        let parsed = parse_home_sections(&value);

        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.sections[0].items.len(), 2);
        let titles: Vec<_> = parsed.sections[0]
            .items
            .iter()
            .map(|i| match i {
                HomeItem::Track(t) => t.title.as_str(),
                _ => panic!("expected track"),
            })
            .collect();
        assert_eq!(titles, vec!["One", "Two"]);
        assert_eq!(
            parsed.shelf_diagnostics[0],
            HomeShelfDiagnostics {
                title: "Dupes".into(),
                classified: 3,
                mapped: 2,
                discarded: 1
            }
        );
    }

    #[test]
    fn parse_home_sections_first_content_tab_selection_and_malformed_or_missing() {
        let good_tab = home_tab_with_sections(vec![serde_json::json!({
            "musicShelfRenderer": {
                "title": { "runs": [{ "text": "OK" }] },
                "contents": [song_item("s1", Some("S"), "musicResponsiveListItemRenderer")]
            }
        })]);
        let tab_without_content = serde_json::json!({ "tabRenderer": { "title": "NoContent" } });
        let value = home_test_response(vec![tab_without_content, good_tab.clone()]);
        let parsed = parse_home_sections(&value);
        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.sections[0].title, "OK");

        assert!(parse_home_sections(&serde_json::json!({}))
            .sections
            .is_empty());
        assert!(parse_home_sections(&serde_json::json!({"contents": null}))
            .sections
            .is_empty());
        assert!(parse_home_sections(&serde_json::json!({"contents": {"singleColumnBrowseResultsRenderer": {"tabs": "nope"}}})).sections.is_empty());
        assert!(parse_home_sections(
            &serde_json::json!({"contents": {"singleColumnBrowseResultsRenderer": {"tabs": []}}})
        )
        .sections
        .is_empty());
        let no_section_contents = home_test_response(vec![
            serde_json::json!({ "tabRenderer": { "content": { "sectionListRenderer": {} } } }),
        ]);
        assert!(parse_home_sections(&no_section_contents)
            .sections
            .is_empty());
        assert!(parse_home_sections(&no_section_contents)
            .shelf_diagnostics
            .is_empty());
    }

    #[test]
    fn parse_home_sections_two_column_and_unsupported_wrappers_remain_unsupported_or_ignored() {
        let two_col = serde_json::json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [home_tab_with_sections(vec![serde_json::json!({
                        "musicShelfRenderer": {
                            "title": { "runs": [{ "text": "X" }] },
                            "contents": [song_item("s1", Some("S"), "musicResponsiveListItemRenderer")]
                        }
                    })])]
                }
            }
        });
        let parsed = parse_home_sections(&two_col);
        assert!(parsed.sections.is_empty());
        assert!(parsed.shelf_diagnostics.is_empty());

        let value = home_test_response(vec![home_tab_with_sections(vec![
            serde_json::json!({ "musicCarouselShelfBasicHeaderRenderer": { "title": "ignored" } }),
            serde_json::json!({
                "musicShelfRenderer": {
                    "title": { "runs": [{ "text": "Shelf" }] },
                    "contents": [
                        { "unknownItemRenderer": {} },
                        song_item("s1", Some("S"), "musicResponsiveListItemRenderer")
                    ]
                }
            }),
        ])]);
        let parsed = parse_home_sections(&value);
        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.shelf_diagnostics.len(), 1);
        assert_eq!(
            parsed.shelf_diagnostics[0],
            HomeShelfDiagnostics {
                title: "Shelf".into(),
                classified: 1,
                mapped: 1,
                discarded: 0
            }
        );
    }

    fn watch_next_song_renderer(
        wrapper: &str,
        video_id: &str,
        title: Option<&str>,
    ) -> serde_json::Value {
        let mut renderer = serde_json::json!({
            "navigationEndpoint": { "watchEndpoint": { "videoId": video_id } }
        });
        if let Some(t) = title {
            renderer["title"] = serde_json::json!({ "runs": [{ "text": t }] });
        }
        serde_json::json!({ wrapper: renderer })
    }

    #[test]
    fn parse_watch_next_canonical_path_order_both_wrappers_and_raw_count() {
        let value = next_response(vec![
            watch_next_song_renderer("compactVideoRenderer", "v1", Some("Song 1")),
            watch_next_song_renderer("musicResponsiveListItemRenderer", "v2", Some("Song 2")),
            watch_next_song_renderer("compactVideoRenderer", "v1", Some("Song 1 Dupe")),
        ]);
        let parsed = parse_watch_next(&value);
        assert_eq!(parsed.raw_item_count, 3);
        assert_eq!(parsed.tracks.len(), 3);
        assert_eq!(parsed.tracks[0].provider_id, "v1");
        assert_eq!(parsed.tracks[0].title, "Song 1");
        assert_eq!(parsed.tracks[1].provider_id, "v2");
        assert_eq!(parsed.tracks[2].provider_id, "v1");
        assert_eq!(parsed.tracks[2].title, "Song 1 Dupe");
    }

    #[test]
    fn parse_watch_next_secondary_results_fallback_and_empty_results() {
        let fallback = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": [
                        serde_json::json!({ "continuationItemRenderer": {} }),
                        serde_json::json!({
                            "results": [
                                watch_next_song_renderer("compactVideoRenderer", "v3", Some("Song 3"))
                            ]
                        })
                    ]
                }
            }
        });
        let parsed = parse_watch_next(&fallback);
        assert_eq!(parsed.raw_item_count, 1);
        assert_eq!(parsed.tracks.len(), 1);
        assert_eq!(parsed.tracks[0].provider_id, "v3");

        let fallback_empty = serde_json::json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "secondaryResults": [
                        serde_json::json!({ "results": [] }),
                        serde_json::json!({
                            "results": [watch_next_song_renderer("compactVideoRenderer", "ignored", Some("I"))]
                        })
                    ]
                }
            }
        });
        let parsed = parse_watch_next(&fallback_empty);
        assert_eq!(parsed.raw_item_count, 0);
        assert!(parsed.tracks.is_empty());
    }

    #[test]
    fn parse_watch_next_renderer_priority_and_title_fallback() {
        let item = serde_json::json!({
            "compactVideoRenderer": {
                "navigationEndpoint": { "watchEndpoint": { "videoId": "vc" } },
                "title": { "runs": [{ "text": "Compact" }] }
            },
            "musicResponsiveListItemRenderer": {
                "navigationEndpoint": { "watchEndpoint": { "videoId": "vm" } },
                "title": { "runs": [{ "text": "Music" }] }
            }
        });
        let parsed = parse_watch_next(&next_response(vec![item]));
        assert_eq!(parsed.raw_item_count, 1);
        assert_eq!(parsed.tracks.len(), 1);
        assert_eq!(parsed.tracks[0].provider_id, "vc");
        assert_eq!(parsed.tracks[0].title, "Compact");

        let no_title = watch_next_song_renderer("musicResponsiveListItemRenderer", "v4", None);
        let parsed = parse_watch_next(&next_response(vec![no_title]));
        assert_eq!(parsed.tracks.len(), 1);
        assert_eq!(parsed.tracks[0].title, "Unknown");
    }

    #[test]
    fn parse_watch_next_skips_unsupported_missing_invalid_and_mapper_failures_but_keeps_raw_count()
    {
        let items = vec![
            serde_json::json!({ "continuationItemRenderer": {} }),
            serde_json::json!({ "compactVideoRenderer": { "title": { "runs": [{ "text": "NoId" }] } } }),
            watch_next_song_renderer("compactVideoRenderer", "ok1", Some("OK1")),
            serde_json::json!({ "musicResponsiveListItemRenderer": { "navigationEndpoint": { "watchEndpoint": { "videoId": 123 } }, "title": { "runs": [{ "text": "BadId" }] } } }),
            watch_next_song_renderer("musicResponsiveListItemRenderer", "ok2", Some("OK2")),
        ];
        let parsed = parse_watch_next(&next_response(items));
        assert_eq!(parsed.raw_item_count, 5);
        assert_eq!(parsed.tracks.len(), 2);
        assert_eq!(parsed.tracks[0].provider_id, "ok1");
        assert_eq!(parsed.tracks[1].provider_id, "ok2");
    }

    #[test]
    fn parse_watch_next_missing_malformed_or_error_structures() {
        let empty = parse_watch_next(&serde_json::json!({}));
        assert_eq!(empty.raw_item_count, 0);
        assert!(empty.tracks.is_empty());

        let missing_secondary = parse_watch_next(&serde_json::json!({
            "contents": { "twoColumnWatchNextResults": {} }
        }));
        assert_eq!(missing_secondary.raw_item_count, 0);
        assert!(missing_secondary.tracks.is_empty());

        let missing_results = parse_watch_next(&serde_json::json!({
            "contents": { "twoColumnWatchNextResults": { "secondaryResults": {} } }
        }));
        assert_eq!(missing_results.raw_item_count, 0);
        assert!(missing_results.tracks.is_empty());

        let malformed = parse_watch_next(&serde_json::json!({
            "contents": { "twoColumnWatchNextResults": { "secondaryResults": { "results": "nope" } } }
        }));
        assert_eq!(malformed.raw_item_count, 0);
        assert!(malformed.tracks.is_empty());

        let with_error = parse_watch_next(&serde_json::json!({
            "error": { "message": "bad" },
            "contents": { "twoColumnWatchNextResults": { "secondaryResults": { "results": [] } } }
        }));
        assert_eq!(with_error.raw_item_count, 0);
        assert!(with_error.tracks.is_empty());
    }
}
