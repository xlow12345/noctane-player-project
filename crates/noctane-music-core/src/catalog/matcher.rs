//! Links metadata-only tracks to a playable recording at another provider.
//!
//! A link is made only when the evidence is strong: an equal ISRC, or the
//! same normalized title and artist with durations within a few seconds (the rule in
//! `dedupe::same_recording`). A shared title alone is never enough, so remixes,
//! covers and live versions are left unmatched rather than guessed.

use super::dedupe::same_recording;
use super::model::CatalogTrack;

/// Picks the playable candidate that is the same recording as `target`, preferring
/// the one most certain to be right (equal ISRC first).
pub fn best_match(target: &CatalogTrack, candidates: &[CatalogTrack]) -> Option<CatalogTrack> {
    let by_isrc = |c: &&CatalogTrack| matches!((&target.isrc, &c.isrc), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b));
    let playable: Vec<&CatalogTrack> = candidates.iter().filter(|c| c.playback.is_full()).collect();
    let found = playable
        .iter()
        .copied()
        .find(by_isrc)
        .or_else(|| playable.iter().copied().find(|c| same_recording(target, c)))?;

    let mut linked = found.clone();
    // Keep the album context and artwork the user is looking at.
    linked.album_title = target.album_title.clone().or(linked.album_title);
    linked.album_ref = target.album_ref.clone().or(linked.album_ref);
    linked.artwork_url = linked.artwork_url.or_else(|| target.artwork_url.clone());
    linked.isrc = linked.isrc.or_else(|| target.isrc.clone());
    linked.musicbrainz_id = target.musicbrainz_id.clone().or(linked.musicbrainz_id);
    linked.release_date = linked.release_date.or_else(|| target.release_date.clone());
    Some(linked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::model::{entity_key, Playback, ProviderId};

    fn track(
        provider: ProviderId,
        id: &str,
        title: &str,
        artist: &str,
        ms: u64,
        isrc: Option<&str>,
        full: bool,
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
            isrc: isrc.map(str::to_string),
            musicbrainz_id: None,
            playback: if full {
                Playback::full()
            } else {
                Playback::none("x")
            },
        }
    }

    #[test]
    fn links_by_isrc_even_when_titles_differ() {
        let meta = track(
            ProviderId::YouTubeMusic,
            "r",
            "Song",
            "Artist",
            200_000,
            Some("US123"),
            false,
        );
        let cand = track(
            ProviderId::Massive,
            "9",
            "Song (Remastered)",
            "Artist",
            205_000,
            Some("us123"),
            true,
        );
        assert_eq!(
            best_match(&meta, &[cand]).unwrap().provider,
            ProviderId::Massive
        );
    }

    #[test]
    fn links_by_title_artist_and_duration() {
        let meta = track(
            ProviderId::YouTubeMusic,
            "r",
            "Sky",
            "Playboi Carti",
            193_000,
            None,
            false,
        );
        let cand = track(
            ProviderId::Soundcloud,
            "a",
            "sky",
            "PLAYBOI CARTI",
            194_000,
            None,
            true,
        );
        assert!(best_match(&meta, &[cand]).is_some());
    }

    #[test]
    fn never_links_a_fan_upload_remix_or_different_length() {
        let meta = track(
            ProviderId::YouTubeMusic,
            "r",
            "Sky",
            "Playboi Carti",
            193_000,
            None,
            false,
        );
        let fan = track(
            ProviderId::Soundcloud,
            "a",
            "Sky",
            "carti fan 99",
            193_000,
            None,
            true,
        );
        let remix = track(
            ProviderId::Soundcloud,
            "b",
            "Sky (Remix)",
            "Playboi Carti",
            193_000,
            None,
            true,
        );
        let live = track(
            ProviderId::Soundcloud,
            "c",
            "Sky",
            "Playboi Carti",
            300_000,
            None,
            true,
        );
        assert!(best_match(&meta, &[fan, remix, live]).is_none());
    }

    #[test]
    fn never_links_to_an_unplayable_candidate() {
        let meta = track(
            ProviderId::YouTubeMusic,
            "r",
            "Sky",
            "A",
            100_000,
            Some("X1"),
            false,
        );
        let cand = track(
            ProviderId::Massive,
            "9",
            "Sky",
            "A",
            100_000,
            Some("X1"),
            false,
        );
        assert!(best_match(&meta, &[cand]).is_none());
    }

    #[test]
    fn a_link_keeps_the_album_context() {
        let mut meta = track(
            ProviderId::YouTubeMusic,
            "r",
            "Sky",
            "A",
            100_000,
            Some("X1"),
            false,
        );
        meta.album_title = Some("Whole Lotta Red".into());
        meta.artwork_url = Some("https://caa/x".into());
        let cand = track(
            ProviderId::Massive,
            "9",
            "Sky",
            "A",
            100_000,
            Some("X1"),
            true,
        );
        let linked = best_match(&meta, &[cand]).unwrap();
        assert_eq!(linked.album_title.as_deref(), Some("Whole Lotta Red"));
        assert_eq!(linked.artwork_url.as_deref(), Some("https://caa/x"));
        assert!(linked.playback.is_full());
    }
}
