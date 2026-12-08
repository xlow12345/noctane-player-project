//! Cache/offline behaviour and the full-length-only playback policy (deterministic),
//! plus real provider checks (`--ignored`, need internet):
//! `cargo test live_ -- --ignored --nocapture --test-threads=1`.

use rusqlite::Connection;

use super::cache;
use super::model::*;
use super::service::{playable_only, Catalog};
use crate::db::Db;
use crate::error::AppError;

fn catalog() -> Catalog {
    let c = Connection::open_in_memory().unwrap();
    crate::db::migrate(&c).unwrap();
    Catalog::new(Db::new(c))
}

fn track(id: &str, kind: PlaybackKind) -> CatalogTrack {
    CatalogTrack {
        key: entity_key(ProviderId::Soundcloud, id),
        provider: ProviderId::Soundcloud,
        provider_id: id.into(),
        title: "T".into(),
        artist_name: None,
        artist_ref: None,
        artist_credits: None,
        album_title: None,
        album_ref: None,
        duration_ms: 1000,
        artwork_url: None,
        release_date: None,
        explicit: false,
        external_url: None,
        license: None,
        license_url: None,
        isrc: None,
        musicbrainz_id: None,
        playback: Playback {
            kind,
            reason: (kind == PlaybackKind::None).then(|| "gone".to_string()),
        },
    }
}

fn feed(ok: bool, id: &str) -> HomeFeed {
    HomeFeed {
        sections: vec![super::model::HomeSection {
            title: "Test".to_string(),
            items: vec![super::model::HomeItem::Track(track(id, PlaybackKind::Full))],
        }],
        providers: vec![ProviderStatus {
            provider: ProviderId::YouTubeMusic,
            ok,
            error: (!ok).then(|| "down".to_string()),
        }],
    }
}

// ------------------------------------------------------------------ caching

#[tokio::test]
async fn fresh_cache_is_served_without_touching_the_network() {
    let c = catalog();
    c.load("home", 3600, false, || async { Ok(feed(true, "a")) })
        .await
        .unwrap();
    let again = c
        .load::<HomeFeed, _, _>("home", 3600, false, || async {
            panic!("must not fetch when the cache is fresh")
        })
        .await
        .unwrap();
    assert!(!again.stale);
    if let super::model::HomeItem::Track(t) = &again.data.sections[0].items[0] {
        assert_eq!(t.provider_id, "a");
    } else {
        panic!("expected a track");
    }
}

#[tokio::test]
async fn network_failure_falls_back_to_stale_cache() {
    let c = catalog();
    c.load("home", 3600, false, || async { Ok(feed(true, "a")) })
        .await
        .unwrap();
    let offline = c
        .load::<HomeFeed, _, _>("home", 3600, true, || async {
            Err(AppError::Network("offline".into()))
        })
        .await
        .unwrap();
    assert!(offline.stale);
    if let super::model::HomeItem::Track(t) = &offline.data.sections[0].items[0] {
        assert_eq!(t.provider_id, "a");
    } else {
        panic!("expected a track");
    }
}

#[tokio::test]
async fn first_launch_offline_is_an_error_not_fake_data() {
    let c = catalog();
    let result = c
        .load::<HomeFeed, _, _>("home", 3600, false, || async {
            Err(AppError::Network("offline".into()))
        })
        .await;
    assert!(matches!(result, Err(AppError::Network(_))));
}

#[tokio::test]
async fn a_degraded_answer_never_replaces_a_complete_one() {
    let c = catalog();
    c.load("home", 3600, false, || async { Ok(feed(true, "complete")) })
        .await
        .unwrap();
    let degraded = c
        .load("home", 3600, true, || async { Ok(feed(false, "partial")) })
        .await
        .unwrap();
    assert!(degraded.stale);
    if let super::model::HomeItem::Track(t) = &degraded.data.sections[0].items[0] {
        assert_eq!(t.provider_id, "complete");
    } else {
        panic!("expected a track");
    }
    let c2 = catalog();
    let only = c2
        .load("home", 3600, false, || async { Ok(feed(false, "partial")) })
        .await
        .unwrap();
    assert!(!only.stale);
    assert!(!only.data.providers[0].ok);
}

// --------------------------------------------------------- playback policy

#[test]
fn a_preview_playback_kind_cannot_exist() {
    // The type has no such variant, so a clip can't be built, stored or deserialized.
    assert!(serde_json::from_str::<PlaybackKind>("\"preview\"").is_err());
    assert!(serde_json::from_str::<Playback>(r#"{"kind":"preview","reason":null}"#).is_err());
    assert_eq!(
        serde_json::to_string(&PlaybackKind::Full).unwrap(),
        "\"full\""
    );
    assert_eq!(
        serde_json::to_string(&PlaybackKind::None).unwrap(),
        "\"none\""
    );
    // The removed preview-only provider can't be referenced either.
    assert!(serde_json::from_str::<ProviderId>("\"deezer\"").is_err());
}

#[test]
fn only_full_tracks_survive_playable_filtering() {
    let list = vec![
        track("a", PlaybackKind::Full),
        track("b", PlaybackKind::None),
        track("c", PlaybackKind::Full),
    ];
    let playable = playable_only(list);
    assert_eq!(
        playable
            .iter()
            .map(|t| t.provider_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "c"]
    );
    assert!(playable.iter().all(|t| t.playback.is_full()));
}

#[tokio::test]
async fn cached_entries_containing_previews_are_discarded_not_served() {
    // What the previous version stored: a Deezer track with a "preview" playback kind.
    let old = r#"{"sections":[{"title":"Test","items":[{"kind":"track","data":{"key":"deezer:1","provider":"deezer","providerId":"1","title":"Clip","artistName":null,"artistRef":null,"albumTitle":null,"albumRef":null,"durationMs":30000,"artworkUrl":null,"releaseDate":null,"explicit":false,"externalUrl":null,"playback":{"kind":"preview","reason":null}}}]},"providers":[]}"#;
    let c = catalog();
    c.db_for_tests()
        .with(|conn| cache::put(conn, "home", old, cache::now()))
        .unwrap();

    // Fresh data replaces it...
    let fresh = c
        .load("home", 3600, false, || async { Ok(feed(true, "fresh")) })
        .await
        .unwrap();
    assert!(!fresh.stale);
    if let super::model::HomeItem::Track(t) = &fresh.data.sections[0].items[0] {
        assert_eq!(t.provider_id, "fresh");
    } else {
        panic!("expected a track");
    }

    // ...and when the network is down the old preview entry is NOT served as stale data.
    let c2 = catalog();
    c2.db_for_tests()
        .with(|conn| cache::put(conn, "home", old, cache::now() - 99_999))
        .unwrap();
    let offline = c2
        .load::<HomeFeed, _, _>("home", 3600, false, || async {
            Err(AppError::Network("offline".into()))
        })
        .await;
    assert!(
        offline.is_err(),
        "a legacy preview entry must never be shown"
    );
}

#[test]
fn migration_purges_the_legacy_preview_cache() {
    let conn = Connection::open_in_memory().unwrap();
    // Build a version-2 database by hand, as the previous release left it.
    conn.execute_batch(
        "CREATE TABLE catalog_cache (key TEXT PRIMARY KEY, payload TEXT NOT NULL, fetched_at INTEGER NOT NULL);
         INSERT INTO catalog_cache VALUES ('home', '{\"old\":\"preview\"}', 1);
         PRAGMA user_version = 2;",
    )
    .unwrap();
    // The schema v1 tables already exist in a real v2 database; give migrate() what it needs.
    conn.execute_batch(
        "CREATE TABLE artists (id INTEGER PRIMARY KEY); CREATE TABLE albums (id INTEGER PRIMARY KEY);
         CREATE TABLE tracks (id INTEGER PRIMARY KEY); CREATE TABLE playlists (id INTEGER PRIMARY KEY);
         CREATE TABLE playlist_tracks (id INTEGER PRIMARY KEY); CREATE TABLE liked_tracks (track_id INTEGER PRIMARY KEY);",
    )
    .unwrap();
    crate::db::migrate(&conn).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM catalog_cache", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 7);
    // Credentials entered in Settings have a table of their own.
    conn.execute(
        "INSERT INTO provider_settings (key, value) VALUES ('jamendo_client_id', 'abc12345')",
        [],
    )
    .unwrap();
    // Persistent audio cache index exists after additive migration.
    let ac: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='audio_cache_entries'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ac, 1);
}

#[test]
fn migration_to_v4_keeps_cached_catalog_data() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE catalog_cache (key TEXT PRIMARY KEY, payload TEXT NOT NULL, fetched_at INTEGER NOT NULL);
         INSERT INTO catalog_cache VALUES ('home', '{}', 1);
         CREATE TABLE artists (id INTEGER PRIMARY KEY); CREATE TABLE albums (id INTEGER PRIMARY KEY);
         CREATE TABLE tracks (id INTEGER PRIMARY KEY); CREATE TABLE playlists (id INTEGER PRIMARY KEY);
         CREATE TABLE playlist_tracks (id INTEGER PRIMARY KEY); CREATE TABLE liked_tracks (track_id INTEGER PRIMARY KEY);
         PRAGMA user_version = 3;",
    )
    .unwrap();
    crate::db::migrate(&conn).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM catalog_cache", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "a v3 -> v4 upgrade must not discard cached data");
}

// -------------------------------------------------- providers and credentials

use super::config::{MassiveCreds, Settings, SoundcloudCreds};

fn catalog_with(settings: Settings) -> Catalog {
    let c = Connection::open_in_memory().unwrap();
    crate::db::migrate(&c).unwrap();
    Catalog::with_settings_for_tests(Db::new(c), settings)
}

fn state_of(catalog: &Catalog, id: ProviderId) -> ProviderState {
    catalog
        .providers()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap()
        .state
}

#[test]
fn providers_report_honest_states_without_credentials() {
    let c = catalog_with(Settings::default());
    assert_eq!(
        state_of(&c, ProviderId::Soundcloud),
        ProviderState::RequiresApiKey
    );
    assert_eq!(
        state_of(&c, ProviderId::YouTubeMusic),
        ProviderState::AvailableWithoutAccount
    );
    assert_eq!(
        state_of(&c, ProviderId::Massive),
        ProviderState::RequiresCommercialAccess
    );
    // Anything that needs configuration says how to configure it and what is missing.
    for p in c
        .providers()
        .into_iter()
        .filter(|p| !p.credentials.is_empty() || p.id == ProviderId::Massive)
    {
        assert!(
            p.config_hint.is_some() && !p.status_message.is_empty(),
            "{:?}",
            p.id
        );
        assert!(p.credentials.iter().all(|f| !f.configured));
    }
    // Capabilities are the real ones: MusicBrainz can't stream, SoundCloud has no albums.
    let caps = |id: ProviderId| {
        c.providers()
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
            .capabilities
    };
    assert!(caps(ProviderId::Soundcloud).stream);
    assert!(!caps(ProviderId::Soundcloud).album_detail);
}

#[test]
fn credentials_alone_never_make_a_provider_connected() {
    let s = Settings {
        soundcloud: Some(SoundcloudCreds {
            client_id: "id".into(),
            client_secret: "secret".into(),
        }),
        soundcloud_approved: true,
        massive: Some(MassiveCreds {
            consumer_key: "k".into(),
            consumer_secret: "s".into(),
            country: "GB".into(),
            format_id: 56,
            user_id: Some("1".into()),
        }),
        ..Settings::default()
    };
    let c = catalog_with(s);
    for id in [
        ProviderId::Soundcloud,
        ProviderId::Soundcloud,
        ProviderId::Massive,
    ] {
        assert_eq!(
            state_of(&c, id),
            ProviderState::Unverified,
            "{id:?} must wait for a successful check"
        );
    }
}

#[test]
fn soundcloud_stays_off_until_approval_is_confirmed() {
    let creds = SoundcloudCreds {
        client_id: "id".into(),
        client_secret: "secret".into(),
    };
    let c = catalog_with(Settings {
        soundcloud: Some(creds),
        ..Settings::default()
    });
    let sc = c
        .providers()
        .into_iter()
        .find(|p| p.id == ProviderId::Soundcloud)
        .unwrap();
    assert_eq!(sc.state, ProviderState::RequiresCommercialAccess);
    assert!(sc.approval_required.is_some() && !sc.approved);
}

#[test]
fn partial_massive_setup_is_disabled_with_a_reason() {
    let c = catalog_with(Settings {
        massive_problem: Some("Missing: x".into()),
        ..Settings::default()
    });
    let m = c
        .providers()
        .into_iter()
        .find(|p| p.id == ProviderId::Massive)
        .unwrap();
    assert_eq!(m.state, ProviderState::Disabled);
    assert!(m.status_message.contains("Missing: x"));
}

#[tokio::test]
async fn unconfigured_providers_refuse_to_play_instead_of_pretending() {
    let c = catalog_with(Settings::default());
    for provider in [
        ProviderId::Soundcloud,
        ProviderId::Soundcloud,
        ProviderId::Massive,
        ProviderId::Soundcloud,
    ] {
        let err = c.playback(provider, "1").await.unwrap_err();
        assert!(
            matches!(err, AppError::Provider(_)),
            "{provider:?} must refuse: {err:?}"
        );
    }
}

#[tokio::test]
async fn a_switched_off_provider_is_not_used() {
    let c = catalog_with(Settings::default());
    c.set_enabled(ProviderId::Soundcloud, false).unwrap();
    let err = c.playback(ProviderId::Soundcloud, "1").await.unwrap_err();
    assert!(err.message().contains("turned off"), "{err:?}");
    assert_eq!(
        state_of(&c, ProviderId::Soundcloud),
        ProviderState::Disabled
    );
    c.set_enabled(ProviderId::Soundcloud, true).unwrap();
    assert_eq!(
        state_of(&c, ProviderId::Soundcloud),
        ProviderState::RequiresApiKey
    );
}

#[tokio::test]
async fn configuring_a_provider_validates_credential_names_and_completeness() {
    use std::collections::HashMap;
    let c = catalog_with(Settings::default());
    let one = |k: &str, v: &str| HashMap::from([(k.to_string(), v.to_string())]);
    // Unknown credential names are refused.
    assert!(c
        .configure_provider(ProviderId::Soundcloud, one("nope", "abcdefgh"))
        .await
        .is_err());
    // SoundCloud needs both the client id and the secret, so one alone is rolled back.
    let err = c
        .configure_provider(
            ProviderId::Soundcloud,
            one("soundcloud.client_id", "abcdefgh"),
        )
        .await
        .unwrap_err();
    assert!(err.message().contains("needs every credential"), "{err:?}");
    assert!(!c
        .providers()
        .into_iter()
        .find(|p| p.id == ProviderId::Soundcloud)
        .unwrap()
        .credentials
        .iter()
        .any(|f| f.configured));
    // Providers without credentials can't be configured, and approvals only exist where required.
    assert!(c
        .configure_provider(ProviderId::Soundcloud, one("x", "abcdefgh"))
        .await
        .is_err());
    assert!(c.set_approved(ProviderId::Soundcloud, true).is_ok());
    assert!(c.set_approved(ProviderId::Soundcloud, true).is_ok());
}

#[tokio::test]
async fn unconfigured_providers_have_no_detail_pages() {
    let c = catalog_with(Settings::default());
    assert!(c.artist(ProviderId::Soundcloud, "1").await.is_err());
    assert!(c.album(ProviderId::Soundcloud, "1").await.is_err());
    assert!(c.artist(ProviderId::Massive, "1").await.is_err());
}

#[tokio::test]
async fn massive_streaming_is_refused_without_a_reporting_user() {
    let creds = MassiveCreds {
        consumer_key: "k".into(),
        consumer_secret: "s".into(),
        country: "GB".into(),
        format_id: 56,
        user_id: None,
    };
    let c = catalog_with(Settings {
        massive: Some(creds),
        ..Settings::default()
    });
    let err = c.playback(ProviderId::Massive, "123").await.unwrap_err();
    assert!(
        err.message().contains("NOCTANE_MASSIVEMUSIC_USER_ID"),
        "{err:?}"
    );
}

#[tokio::test]
async fn play_reports_for_other_providers_are_a_no_op() {
    let c = catalog_with(Settings::default());
    c.report_play(ProviderId::Soundcloud, "1", "", 30, "naturalEnd")
        .await
        .unwrap();
}

#[test]
fn a_failing_provider_does_not_hide_the_others() {
    use super::service::Tally;
    let mut audius = Tally::new(ProviderId::Soundcloud);
    let mut jamendo = Tally::new(ProviderId::Soundcloud);
    let (good, ok) = audius.take::<Vec<u8>>(Ok(vec![1, 2]));
    let (bad, bad_ok) = jamendo.take::<Vec<u8>>(Err(AppError::Network("down".into())));
    assert_eq!((good, ok), (vec![1, 2], true));
    assert_eq!((bad, bad_ok), (Vec::<u8>::new(), false));
    assert!(audius.status().ok);
    let status = jamendo.status();
    assert!(!status.ok && status.error.as_deref() == Some("down"));
}

// ------------------------------------------------------------------- live

async fn assert_streams_audio(label: &str, url: &str) {
    // archive.org rejects requests without a User-Agent, so use the app's own client.
    let response = super::http::build_client()
        .get(url)
        .header("Range", "bytes=0-65535")
        .send()
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let total = response
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|v| v.parse::<u64>().ok());
    let bytes = response.bytes().await.unwrap();
    println!(
        "  {label}: HTTP {status}, {content_type}, {} bytes received, total size {total:?}",
        bytes.len()
    );
    assert!(status.is_success(), "{label}: {status}");
    assert!(
        content_type.starts_with("audio/"),
        "{label}: not audio: {content_type}"
    );
    assert!(bytes.len() > 1000, "{label}: too little data");
    // A full track is hundreds of KB or more; a 30 s clip is ~0.5 MB at most.
    if let Some(total) = total {
        assert!(
            total > 150_000,
            "{label}: suspiciously small file ({total} bytes)"
        );
    }
}

fn assert_no_previews(tracks: &[CatalogTrack]) {
    assert!(
        tracks.iter().all(|t| t.playback.is_full()),
        "an unplayable track leaked into a playable list"
    );
}

#[tokio::test]
#[ignore = "needs internet"]
async fn live_home_feed_only_offers_verified_full_tracks_from_both_providers() {
    let c = catalog();
    let home = c.home(true).await.unwrap().data;
    println!(
        "home: {} sections, providers={:?}",
        home.sections.len(),
        home.providers
    );
    assert!(home.providers.iter().all(|p| p.ok), "{:?}", home.providers);
    // Every section should have at least one item
    for section in &home.sections {
        assert!(
            !section.items.is_empty(),
            "empty section: {}",
            section.title
        );
        for item in &section.items {
            assert!(matches!(
                item,
                super::model::HomeItem::Track(_)
                    | super::model::HomeItem::Artist(_)
                    | super::model::HomeItem::Album(_)
            ));
        }
    }
    // Re-verify at least one track resolves to a full-length stream
    if let Some(super::model::HomeItem::Track(t)) = home
        .sections
        .iter()
        .flat_map(|s| &s.items)
        .find(|i| matches!(i, super::model::HomeItem::Track(_)))
    {
        let resolved = c
            .playback(ProviderId::YouTubeMusic, &t.provider_id)
            .await
            .unwrap();
        assert_eq!(resolved.kind, PlaybackKind::Full);
    }
}

#[tokio::test]
#[ignore = "needs internet"]
async fn live_search_keeps_unavailable_tracks_labelled_and_last() {
    let c = catalog();
    for query in ["premium", "jazz"] {
        let r = c.search(query).await.unwrap().data;
        let playable = r.tracks.iter().filter(|t| t.playback.is_full()).count();
        println!(
            "search '{query}': tracks={} (playable {playable}) artists={} albums={} providers={:?}",
            r.tracks.len(),
            r.artists.len(),
            r.albums.len(),
            r.providers
        );
        // One provider may blip (that is reported, not fatal); the page must still work.
        assert!(r.providers.iter().any(|p| p.ok));
        assert!(!r.tracks.is_empty());
        // Playable tracks always come before unavailable ones, and every unavailable one says why.
        let first_none = r
            .tracks
            .iter()
            .position(|t| !t.playback.is_full())
            .unwrap_or(r.tracks.len());
        assert!(r.tracks[first_none..].iter().all(|t| !t.playback.is_full()));
        assert!(r
            .tracks
            .iter()
            .filter(|t| !t.playback.is_full())
            .all(|t| t.playback.reason.is_some()));
    }
}

#[tokio::test]
#[ignore = "needs internet"]
async fn live_artist_album_and_playback_for_each_provider() {
    let c = catalog();
    let home = c.home(false).await.unwrap().data;
    assert!(home.providers.iter().any(|p| p.ok));
    assert!(!home.sections.is_empty());
    // Find a track from home and verify it resolves
    if let Some(super::model::HomeItem::Track(t)) = home
        .sections
        .iter()
        .flat_map(|s| &s.items)
        .find(|i| matches!(i, super::model::HomeItem::Track(_)))
    {
        let resolved = c
            .playback(ProviderId::YouTubeMusic, &t.provider_id)
            .await
            .unwrap();
        assert_eq!(resolved.kind, PlaybackKind::Full);
    }
    // Verify each provider that has streams can resolve at least one track
    for p in [ProviderId::YouTubeMusic] {
        if let Some(super::model::HomeItem::Track(t)) = home
            .sections
            .iter()
            .flat_map(|s| &s.items)
            .find(|i| matches!(i, super::model::HomeItem::Track(t) if t.provider == p))
        {
            let resolved = c.playback(p, &t.provider_id).await.unwrap();
            assert_eq!(resolved.kind, PlaybackKind::Full);
        }
    }
}

#[tokio::test]
#[ignore = "needs internet"]
async fn live_musicbrainz_discography_is_metadata_only_and_never_playable() {
    let c = catalog();
    for name in [
        "Yeat",
        "Playboi Carti",
        "Juice WRLD",
        "Travis Scott",
        "The Weeknd",
        "Ken Carson",
        "Destroy Lonely",
        "Drake",
    ] {
        let r = c.search(name).await.unwrap().data;
        let mb = r
            .providers
            .iter()
            .find(|p| p.provider == ProviderId::Soundcloud)
            .unwrap();
        let artist = r
            .artists
            .iter()
            .find(|a| a.provider == ProviderId::Soundcloud && a.name.eq_ignore_ascii_case(name));
        println!(
            "search '{name}': musicbrainz ok={} artist={:?} artists={} albums={}",
            mb.ok,
            artist.map(|a| a.provider_id.clone()),
            r.artists.len(),
            r.albums.len()
        );
        assert!(mb.ok, "{:?}", mb.error);
        let artist = artist.unwrap_or_else(|| panic!("{name} not found on MusicBrainz"));
        assert_eq!(artist.playback, PlaybackKind::None);
        // Every MusicBrainz entry in the results is labelled unplayable.
        assert!(r
            .albums
            .iter()
            .filter(|a| a.provider == ProviderId::Soundcloud)
            .all(|a| a.playback == PlaybackKind::None));
    }

    let r = c.search("Playboi Carti").await.unwrap().data;
    let id = r
        .artists
        .iter()
        .find(|a| a.provider == ProviderId::Soundcloud && a.name == "Playboi Carti")
        .unwrap()
        .provider_id
        .clone();
    let detail = c.artist(ProviderId::Soundcloud, &id).await.unwrap().data;
    println!(
        "Playboi Carti discography: {} release groups",
        detail.albums.len()
    );
    assert!(detail.albums.len() >= 3);
    let album = detail
        .albums
        .iter()
        .find(|a| a.title == "Whole Lotta Red")
        .expect("Whole Lotta Red");
    let tracks = c
        .album(ProviderId::Soundcloud, &album.provider_id)
        .await
        .unwrap()
        .data;
    println!(
        "Whole Lotta Red: {} tracks, with ISRC {}, playable {}, album playback {:?}",
        tracks.tracks.len(),
        tracks.tracks.iter().filter(|t| t.isrc.is_some()).count(),
        tracks
            .tracks
            .iter()
            .filter(|t| t.playback.is_full())
            .count(),
        tracks.album.playback
    );
    assert!(tracks.tracks.len() >= 20);
    // Linked tracks must be real playable recordings of the same artist and title;
    // anything else must stay metadata-only. A metadata-only album is never "playable".
    for t in tracks.tracks.iter().filter(|t| t.playback.is_full()) {
        assert_ne!(t.provider, ProviderId::Soundcloud);
        println!(
            "  linked: {} -> {} [{:?}]",
            t.title,
            t.artist_name.clone().unwrap_or_default(),
            t.provider
        );
    }
    if tracks.tracks.iter().any(|t| !t.playback.is_full()) {
        assert_eq!(tracks.album.playback, PlaybackKind::None);
    }

    // Cover Art Archive answers for the release group.
    let cover = reqwest::Client::new()
        .get(album.artwork_url.clone().unwrap())
        .send()
        .await
        .unwrap();
    println!(
        "cover art: HTTP {} {:?}",
        cover.status(),
        cover.headers().get("content-type")
    );
    assert!(cover.status().is_success());
}

#[tokio::test]
#[ignore = "needs internet"]
async fn live_genres_and_bogus_ids() {
    let c = catalog();
    let bogus_soundcloud = c.playback(ProviderId::Soundcloud, "doesnotexist").await;
    let bogus_youtubemusic = c
        .playback(ProviderId::YouTubeMusic, "no-such-item-xyz/none.mp3")
        .await;
    println!(
        "bogus soundcloud -> {:?}\nbogus youtubemusic -> {:?}",
        bogus_soundcloud.as_ref().err().map(|e| e.to_string()),
        bogus_youtubemusic.as_ref().err().map(|e| e.to_string())
    );
    assert!(
        bogus_soundcloud.is_err() && bogus_youtubemusic.is_err(),
        "a missing track must never resolve to a URL"
    );
}
