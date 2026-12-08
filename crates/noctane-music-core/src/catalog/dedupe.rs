//! Merging results from several providers without creating duplicates.
//!
//! Two entries are treated as the same thing only when the evidence is strong:
//! * tracks: same normalized title AND artist AND (when both known) durations
//!   within a few seconds. A shared title alone is never enough, because
//!   different recordings (live, remix, cover) often share one.
//! * albums: same normalized title AND artist.
//! * artists are never merged across providers: two artists sharing a name are
//!   not necessarily the same person (e.g. a fan account named after a band).

use std::collections::HashSet;

use super::model::*;

/// Maximum duration difference for two tracks to count as the same recording.
const DURATION_TOLERANCE_MS: u64 = 3_000;

/// Lowercase, punctuation-free, single-spaced form used to compare names.
pub fn normalize(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Title used to compare recordings: like [`normalize`], but a "(feat. …)" / "(with …)"
/// credit is dropped, because providers differ on whether they print it. Anything that
/// marks a different version, such as "(Remix)", "(Live)" or "(Remastered)", is kept, so
/// those stay distinct recordings.
pub fn title_key(title: &str) -> String {
    let mut out = String::new();
    let mut rest = title;
    while let Some(start) = rest.find(['(', '[']) {
        let close = if rest[start..].starts_with('(') {
            ')'
        } else {
            ']'
        };
        let Some(len) = rest[start..].find(close) else {
            break;
        };
        let inner = rest[start + 1..start + len].trim().to_lowercase();
        out.push_str(&rest[..start]);
        let credit = ["feat", "ft.", "ft ", "featuring", "with "]
            .iter()
            .any(|p| inner.starts_with(p));
        if !credit {
            out.push_str(&rest[start..start + len + 1]);
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    normalize(&out)
}

/// The individual artist names in a credit such as "A, B & C feat. D", normalized.
fn credited_artists(credit: &str) -> Vec<String> {
    let lowered = credit.to_lowercase();
    let unified = lowered
        .replace(" feat. ", ",")
        .replace(" feat ", ",")
        .replace(" ft. ", ",")
        .replace(" featuring ", ",")
        .replace(" & ", ",")
        .replace(" x ", ",")
        .replace(" and ", ",");
    unified
        .split(',')
        .map(normalize)
        .filter(|n| !n.is_empty())
        .collect()
}

/// Same artist, allowing a different credit style: equal credits, or the credited
/// names overlap (a track credited to "A, B" is also by "A").
fn same_artist(a: Option<&str>, b: Option<&str>) -> bool {
    let (a, b) = (a.unwrap_or(""), b.unwrap_or(""));
    if normalize(a) == normalize(b) {
        return true;
    }
    let (la, lb) = (credited_artists(a), credited_artists(b));
    !la.is_empty() && la.iter().any(|x| lb.contains(x))
}

pub fn same_recording(a: &CatalogTrack, b: &CatalogTrack) -> bool {
    // Equal ISRCs name the same recording whatever the spelling or provider.
    if let (Some(x), Some(y)) = (a.isrc.as_deref(), b.isrc.as_deref()) {
        // Equal ISRCs name one recording; different ISRCs are different recordings
        // (remaster, re-record, live) however alike the titles look.
        return x.eq_ignore_ascii_case(y);
    }
    // A clean and an explicit version are different recordings.
    if a.explicit != b.explicit {
        return false;
    }
    if title_key(&a.title) != title_key(&b.title)
        || !same_artist(a.artist_name.as_deref(), b.artist_name.as_deref())
    {
        return false;
    }
    if a.duration_ms > 0 && b.duration_ms > 0 {
        return a.duration_ms.abs_diff(b.duration_ms) <= DURATION_TOLERANCE_MS;
    }
    // Without durations we cannot tell recordings apart, so keep both.
    false
}

/// Removes repeated tracks, keeping the entry that is easiest to play.
pub fn dedupe_tracks(list: Vec<CatalogTrack>) -> Vec<CatalogTrack> {
    let mut out: Vec<CatalogTrack> = Vec::with_capacity(list.len());
    for track in list {
        let existing = out
            .iter()
            .position(|t| t.key == track.key || same_recording(t, &track));
        match existing {
            Some(i) if track.playback.kind.is_better_than(out[i].playback.kind) => out[i] = track,
            Some(_) => {}
            None => out.push(track),
        }
    }
    out
}

pub fn dedupe_albums(list: Vec<CatalogAlbum>) -> Vec<CatalogAlbum> {
    let identity = |a: &CatalogAlbum| {
        (
            normalize(&a.title),
            normalize(a.artist_name.as_deref().unwrap_or("")),
        )
    };
    let mut out: Vec<CatalogAlbum> = Vec::with_capacity(list.len());
    for album in list {
        let existing = out
            .iter()
            .position(|a| a.key == album.key || identity(a) == identity(&album));
        match existing {
            Some(i) if album.playback.is_better_than(out[i].playback) => out[i] = album,
            Some(_) => {}
            None => out.push(album),
        }
    }
    out
}

/// Only exact repeats (same provider and id) are removed.
pub fn dedupe_artists(list: Vec<CatalogArtist>) -> Vec<CatalogArtist> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|a| seen.insert(a.key.clone()))
        .collect()
}

/// Alternates items from two lists so both providers are visible near the top.
pub fn interleave<T>(a: Vec<T>, b: Vec<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut a, mut b) = (a.into_iter(), b.into_iter());
    loop {
        match (a.next(), b.next()) {
            (None, None) => break,
            (x, y) => {
                out.extend(x);
                out.extend(y);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(
        provider: ProviderId,
        id: &str,
        title: &str,
        artist: &str,
        ms: u64,
        kind: PlaybackKind,
    ) -> CatalogTrack {
        CatalogTrack {
            key: entity_key(provider, id),
            provider,
            provider_id: id.into(),
            title: title.into(),
            artist_name: Some(artist.into()),
            artist_ref: None,
            artist_credits: None,
            album_title: None,
            album_ref: None,
            duration_ms: ms,
            artwork_url: None,
            release_date: None,
            explicit: false,
            external_url: None,
            license: None,
            license_url: None,
            isrc: None,
            musicbrainz_id: None,
            playback: Playback { kind, reason: None },
        }
    }

    #[test]
    fn featured_credits_do_not_split_one_recording() {
        let mb = t(
            ProviderId::YouTubeMusic,
            "r",
            "FE!N",
            "Travis Scott, Playboi Carti",
            191_000,
            PlaybackKind::None,
        );
        let au = t(
            ProviderId::Soundcloud,
            "a",
            "FE!N (feat. Playboi Carti)",
            "Travis Scott",
            191_500,
            PlaybackKind::Full,
        );
        assert_eq!(dedupe_tracks(vec![mb, au]).len(), 1);
        assert_eq!(title_key("Song (feat. X) [Live]"), "song live");
        assert_eq!(title_key("Song (Remix)"), "song remix");
    }

    #[test]
    fn remixes_live_and_remastered_versions_stay_distinct() {
        let studio = t(
            ProviderId::Soundcloud,
            "1",
            "Song",
            "Artist",
            200_000,
            PlaybackKind::Full,
        );
        for version in [
            "Song (Remix)",
            "Song (Live)",
            "Song (Remastered)",
            "Song (Clean)",
        ] {
            let other = t(
                ProviderId::Soundcloud,
                "2",
                version,
                "Artist",
                200_500,
                PlaybackKind::Full,
            );
            assert_eq!(
                dedupe_tracks(vec![studio.clone(), other]).len(),
                2,
                "{version}"
            );
        }
    }

    #[test]
    fn clean_and_explicit_versions_are_different_recordings() {
        let clean = t(
            ProviderId::Soundcloud,
            "1",
            "Song",
            "Artist",
            200_000,
            PlaybackKind::Full,
        );
        let mut explicit = t(
            ProviderId::Soundcloud,
            "2",
            "Song",
            "Artist",
            200_000,
            PlaybackKind::Full,
        );
        explicit.explicit = true;
        assert_eq!(dedupe_tracks(vec![clean, explicit]).len(), 2);
    }

    #[test]
    fn a_different_artist_with_the_same_title_is_not_a_match() {
        let a = t(
            ProviderId::Soundcloud,
            "1",
            "Sky",
            "Playboi Carti",
            193_000,
            PlaybackKind::Full,
        );
        let b = t(
            ProviderId::Soundcloud,
            "2",
            "Sky",
            "Carti Fan 99",
            193_000,
            PlaybackKind::Full,
        );
        assert_eq!(dedupe_tracks(vec![a, b]).len(), 2);
    }

    #[test]
    fn equal_isrcs_are_one_recording_even_with_different_titles_and_lengths() {
        let mut a = t(
            ProviderId::Soundcloud,
            "1",
            "Song",
            "Artist",
            200_000,
            PlaybackKind::None,
        );
        let mut b = t(
            ProviderId::Soundcloud,
            "2",
            "Song (Remastered)",
            "Artist",
            260_000,
            PlaybackKind::Full,
        );
        a.isrc = Some("USUG11800685".into());
        b.isrc = Some("usug11800685".into());
        let merged = dedupe_tracks(vec![a, b]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].provider, ProviderId::Soundcloud);
    }

    #[test]
    fn different_isrcs_with_the_same_title_stay_separate() {
        let mut a = t(
            ProviderId::Soundcloud,
            "1",
            "Song",
            "Artist",
            200_000,
            PlaybackKind::Full,
        );
        let mut b = t(
            ProviderId::Soundcloud,
            "2",
            "Song",
            "Artist",
            200_500,
            PlaybackKind::Full,
        );
        a.isrc = Some("AAA".into());
        b.isrc = Some("BBB".into());
        // Same title, artist and length, but the ISRCs say they are different recordings.
        assert_eq!(dedupe_tracks(vec![a, b]).len(), 2);
    }

    #[test]
    fn normalization_ignores_case_punctuation_and_spacing() {
        assert_eq!(normalize("  Don't  Stop-Me Now! "), "don t stop me now");
        assert_eq!(normalize("BJÖRK"), "björk");
    }

    #[test]
    fn same_recording_across_providers_keeps_the_playable_one() {
        let unavailable = t(
            ProviderId::Soundcloud,
            "1",
            "Song",
            "Artist",
            200_000,
            PlaybackKind::None,
        );
        let full = t(
            ProviderId::Soundcloud,
            "a",
            "song",
            "ARTIST",
            201_500,
            PlaybackKind::Full,
        );
        let merged = dedupe_tracks(vec![unavailable, full]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].provider, ProviderId::Soundcloud);
        assert_eq!(merged[0].playback.kind, PlaybackKind::Full);
    }

    #[test]
    fn same_title_but_different_recording_is_not_merged() {
        let studio = t(
            ProviderId::Soundcloud,
            "1",
            "Song",
            "Artist",
            200_000,
            PlaybackKind::Full,
        );
        let live = t(
            ProviderId::Soundcloud,
            "2",
            "Song",
            "Artist",
            330_000,
            PlaybackKind::Full,
        );
        let cover = t(
            ProviderId::Soundcloud,
            "3",
            "Song",
            "Someone Else",
            200_000,
            PlaybackKind::Full,
        );
        assert_eq!(dedupe_tracks(vec![studio, live, cover]).len(), 3);
    }

    #[test]
    fn unknown_durations_are_never_treated_as_equal() {
        let a = t(
            ProviderId::Soundcloud,
            "1",
            "Song",
            "Artist",
            0,
            PlaybackKind::Full,
        );
        let b = t(
            ProviderId::Soundcloud,
            "2",
            "Song",
            "Artist",
            0,
            PlaybackKind::Full,
        );
        assert_eq!(dedupe_tracks(vec![a, b]).len(), 2);
    }

    #[test]
    fn repeated_ids_collapse() {
        let a = t(
            ProviderId::Soundcloud,
            "1",
            "A",
            "X",
            1000,
            PlaybackKind::Full,
        );
        assert_eq!(dedupe_tracks(vec![a.clone(), a]).len(), 1);
    }

    #[test]
    fn artists_are_only_deduplicated_by_provider_identity() {
        let artist = |p: ProviderId, id: &str| CatalogArtist {
            key: entity_key(p, id),
            provider: p,
            provider_id: id.into(),
            name: "Same Name".into(),
            image_url: None,
            followers: None,
            album_count: None,
            external_url: None,
            playback: PlaybackKind::Full,
        };
        let list = vec![
            artist(ProviderId::Soundcloud, "27"),
            artist(ProviderId::Soundcloud, "x"),
            artist(ProviderId::Soundcloud, "27"),
        ];
        assert_eq!(dedupe_artists(list).len(), 2);
    }

    #[test]
    fn interleave_alternates_and_keeps_leftovers() {
        assert_eq!(
            interleave(vec![1, 3, 5, 7], vec![2, 4]),
            vec![1, 2, 3, 4, 5, 7]
        );
        assert_eq!(interleave::<i32>(vec![], vec![]), Vec::<i32>::new());
    }
}
