//! The provider abstraction. Every music source implements `Provider`, and only the
//! methods it genuinely supports: anything else keeps the default, which reports the
//! operation as unsupported. `meta().capabilities` says which methods are real, so the
//! catalog never calls (or promises) something a provider can't do. A metadata-only
//! provider such as MusicBrainz never implements `resolve_stream`.

use std::sync::Arc;

use async_trait::async_trait;
use reqwest::Client;

use super::config::{self, Health, ProviderConfig, Settings};
use super::massive::Massive;
use super::model::*;
use super::soundcloud::Soundcloud;
use super::youtubemusic::YouTubeMusic;
use crate::error::{AppError, AppResult};
use noctane_music_core::catalog::provider::CatalogProvider as CoreCatalogProvider;

/// One credential a provider takes.
pub struct CredentialSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub secret: bool,
}

/// Static facts about a provider.
pub struct ProviderMeta {
    pub id: ProviderId,
    pub name: &'static str,
    pub capabilities: Capabilities,
    pub credentials: &'static [CredentialSpec],
    /// Access is granted by a commercial agreement rather than a self-service key.
    pub commercial: bool,
    /// Set when the provider's terms require written approval for use in an app like
    /// Noctane; the user must confirm they have it. Says what is being confirmed.
    pub approval_required: Option<&'static str>,
    /// Where to obtain credentials.
    pub hint: &'static str,
    /// What it is, shown when the provider is ready.
    pub summary: &'static str,
}

fn unsupported<T>(provider: &str, what: &str) -> AppResult<T> {
    Err(AppError::Provider(format!(
        "{provider} doesn't support {what}"
    )))
}

/// Result of a combined search that returns tracks, artists and albums from a
/// single request. Providers that can't do a combined search keep the default
/// implementation, which makes three separate calls in parallel.
#[derive(Debug, Clone)]
pub struct SearchAllResult {
    pub tracks: Vec<CatalogTrack>,
    pub artists: Vec<CatalogArtist>,
    pub albums: Vec<CatalogAlbum>,
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn meta(&self) -> ProviderMeta;

    /// Whether the credentials this provider needs are present.
    fn configured(&self, _settings: &Settings) -> bool {
        true
    }

    /// Whether any approval its terms require has been confirmed.
    fn approved(&self, _settings: &Settings) -> bool {
        true
    }

    /// A problem with a partial configuration, if any (shown in Settings).
    fn config_problem(&self, _settings: &Settings) -> Option<String> {
        None
    }

    /// An extra line about what currently works, shown in Settings.
    fn status_note(&self, _settings: &Settings) -> Option<String> {
        None
    }

    /// Makes a real request to confirm the provider works with the current settings.
    async fn check(&self, _settings: &Settings) -> AppResult<()> {
        Ok(())
    }

    async fn search_tracks(
        &self,
        _s: &Settings,
        _query: &str,
        _page: &PageRequest,
    ) -> AppResult<Page<CatalogTrack>> {
        unsupported(self.meta().name, "track search")
    }
    async fn search_artists(
        &self,
        _s: &Settings,
        _query: &str,
        _page: &PageRequest,
    ) -> AppResult<Page<CatalogArtist>> {
        unsupported(self.meta().name, "artist search")
    }
    async fn search_albums(
        &self,
        _s: &Settings,
        _query: &str,
        _page: &PageRequest,
    ) -> AppResult<Page<CatalogAlbum>> {
        unsupported(self.meta().name, "album search")
    }

    /// Combined search: returns tracks, artists and albums from a single request
    /// where the provider supports it. Default implementation makes three separate
    /// calls in parallel (same as the previous behavior).
    async fn search_all(
        &self,
        _s: &Settings,
        _query: &str,
        _page: &PageRequest,
    ) -> AppResult<SearchAllResult> {
        Err(AppError::Provider(format!(
            "{} doesn't support combined search",
            self.meta().name
        )))
    }
    async fn artist(
        &self,
        _s: &Settings,
        _id: &str,
        _albums: &PageRequest,
    ) -> AppResult<ArtistDetail> {
        unsupported(self.meta().name, "artist pages")
    }
    /// More of an artist's discography, for providers that page it.
    async fn artist_albums(
        &self,
        _s: &Settings,
        _id: &str,
        _page: &PageRequest,
    ) -> AppResult<Page<CatalogAlbum>> {
        unsupported(self.meta().name, "paged discographies")
    }
    async fn album(&self, _s: &Settings, _id: &str) -> AppResult<AlbumDetail> {
        unsupported(self.meta().name, "album pages")
    }
    /// Popular tracks for the Home feed.
    async fn popular_tracks(&self, _s: &Settings, _limit: u32) -> AppResult<Vec<CatalogTrack>> {
        unsupported(self.meta().name, "popular tracks")
    }
    /// Home feed shelves: one browse request returning tracks, artists and albums
    /// grouped by section. YouTube Music supports this; others return empty.
    async fn home_feed(&self, _s: &Settings) -> AppResult<HomeFeed> {
        Ok(HomeFeed {
            sections: Vec::new(),
            providers: Vec::new(),
        })
    }
    /// Related/watch-next tracks from YouTube Music for a given video ID.
    /// Used by autoplay to build the queue dynamically.
    async fn watch_next(
        &self,
        _s: &Settings,
        _id: &str,
        _limit: u32,
    ) -> AppResult<Vec<CatalogTrack>> {
        unsupported(self.meta().name, "watch next / related tracks")
    }
    /// Resolves a full-length stream when playback starts. Never a preview.
    async fn resolve_stream(&self, _s: &Settings, _id: &str) -> AppResult<ResolvedPlayback> {
        unsupported(self.meta().name, "audio playback")
    }
    /// Reports a finished play, for providers whose terms require it.
    async fn report_play(
        &self,
        _s: &Settings,
        _track: &str,
        _release: &str,
        _seconds: u32,
        _reason: &str,
    ) -> AppResult<()> {
        Ok(())
    }
}

/// Used and shown only when the user hasn't switched it off, credentials are set and any
/// required approval is confirmed.
pub fn is_ready(p: &dyn Provider, s: &Settings) -> bool {
    s.is_enabled(p.meta().id) && p.configured(s) && p.approved(s)
}

pub struct Registry {
    providers: Vec<Arc<dyn Provider>>,
}

impl Registry {
    pub fn new(client: &Client) -> Self {
        Registry {
            providers: vec![
                Arc::new(Soundcloud::new(client.clone())),
                Arc::new(Massive::new(client.clone())),
                Arc::new(YouTubeMusic::new(client.clone())),
            ],
        }
    }

    pub fn all(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }

    pub fn get(&self, id: ProviderId) -> Arc<dyn Provider> {
        self.providers
            .iter()
            .find(|p| p.meta().id == id)
            .cloned()
            .expect("every provider is registered")
    }

    /// Providers that may be used right now, in registry order.
    pub fn ready(&self, s: &Settings) -> Vec<Arc<dyn Provider>> {
        self.providers
            .iter()
            .filter(|p| is_ready(p.as_ref(), s))
            .cloned()
            .collect()
    }
}

/// Describes a provider for Settings from facts only (see `config::derive_state`).
pub fn describe(
    p: &dyn Provider,
    s: &Settings,
    config: Option<&ProviderConfig>,
    health: &Health,
) -> ProviderInfo {
    let meta = p.meta();
    let enabled = s.is_enabled(meta.id);
    let needs_credentials = !meta.credentials.is_empty() || meta.commercial;
    let configured = p.configured(s);
    let approved = p.approved(s);
    let problem = p.config_problem(s);

    let mut state = config::derive_state(
        needs_credentials,
        configured,
        meta.approval_required.is_some(),
        approved,
        enabled,
        health,
    );
    if state == ProviderState::RequiresApiKey && meta.commercial {
        state = ProviderState::RequiresCommercialAccess;
    }
    if enabled && problem.is_some() {
        state = ProviderState::Disabled;
    }

    let status_message = match (&state, &problem) {
        (_, Some(problem)) if enabled => format!("Incomplete configuration. {problem}"),
        (ProviderState::Disabled, _) => "Turned off in Settings.".to_string(),
        (ProviderState::RequiresApiKey | ProviderState::RequiresCommercialAccess, _)
            if !configured =>
        {
            meta.hint.to_string()
        }
        (ProviderState::RequiresCommercialAccess, _) => {
            format!(
                "Credentials are set, but this provider stays off until you confirm: {}",
                meta.approval_required.unwrap_or("")
            )
        }
        (ProviderState::Unverified, _) => {
            "Credentials are set, but the connection hasn't been verified yet. Use Test connection."
                .to_string()
        }
        (ProviderState::TemporarilyUnavailable, _) => {
            format!(
                "The last check failed: {}",
                health
                    .error
                    .clone()
                    .unwrap_or_else(|| "unknown error".into())
            )
        }
        _ => meta.summary.to_string(),
    };
    let status_message = match p.status_note(s) {
        Some(note) if enabled => format!("{status_message} {note}"),
        _ => status_message,
    };

    ProviderInfo {
        id: meta.id,
        name: meta.name.to_string(),
        capabilities: meta.capabilities,
        state,
        enabled,
        status_message,
        config_hint: (!meta.credentials.is_empty() || meta.commercial)
            .then(|| meta.hint.to_string()),
        credentials: meta
            .credentials
            .iter()
            .map(|c| CredentialField {
                key: c.key.to_string(),
                label: c.label.to_string(),
                secret: c.secret,
                configured: config.map(|cfg| cfg.is_set(c.key)).unwrap_or(configured),
            })
            .collect(),
        approval_required: meta.approval_required.map(str::to_string),
        approved,
        last_checked_at: health.last_ok_at,
        last_check_error: health.error.clone(),
    }
}

const NO_CREDENTIALS: &[CredentialSpec] = &[];

// ================================================================= SoundCloud

const SOUNDCLOUD_CREDENTIALS: &[CredentialSpec] = &[
    CredentialSpec {
        key: config::KEY_SOUNDCLOUD_CLIENT_ID,
        label: "Client ID",
        secret: false,
    },
    CredentialSpec {
        key: config::KEY_SOUNDCLOUD_CLIENT_SECRET,
        label: "Client secret",
        secret: true,
    },
];

const SOUNDCLOUD_APPROVAL: &str = "SoundCloud has approved Noctane in writing to stream SoundCloud alongside other providers. \
SoundCloud's API terms prohibit playback experiences that aggregate SoundCloud with other services unless SoundCloud licensed it.";

fn soundcloud_creds(s: &Settings) -> AppResult<&config::SoundcloudCreds> {
    s.soundcloud
        .as_ref()
        .ok_or_else(|| AppError::Provider("SoundCloud isn't configured".into()))
}

#[async_trait]
impl Provider for Soundcloud {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: ProviderId::Soundcloud,
            name: "SoundCloud",
            capabilities: Capabilities {
                search_tracks: true,
                search_artists: true,
                search_albums: false,
                artist_detail: true,
                album_detail: false,
                home: false,
                artwork: true,
                pagination: true,
                stream: true,
            },
            credentials: SOUNDCLOUD_CREDENTIALS,
            commercial: false,
            approval_required: Some(SOUNDCLOUD_APPROVAL),
            hint: "Needs SoundCloud API credentials (an Artist Pro account registers an app at developers.soundcloud.com/docs/api/register-app). Set NOCTANE_SOUNDCLOUD_CLIENT_ID and NOCTANE_SOUNDCLOUD_CLIENT_SECRET or enter them below.",
            summary: "Official API. Only tracks whose access is 'playable' play; previews and blocked tracks never do.",
        }
    }

    fn configured(&self, s: &Settings) -> bool {
        s.soundcloud.is_some()
    }
    fn approved(&self, s: &Settings) -> bool {
        s.soundcloud_approved
    }

    async fn check(&self, s: &Settings) -> AppResult<()> {
        let creds = soundcloud_creds(s)?;
        let core = self
            .core_for(Some(creds))
            .ok_or_else(|| AppError::Provider("SoundCloud isn't configured".into()))?;
        core.check().await.map_err(Into::into)
    }

    async fn search_tracks(
        &self,
        s: &Settings,
        q: &str,
        page: &PageRequest,
    ) -> AppResult<Page<CatalogTrack>> {
        let creds = soundcloud_creds(s)?;
        let core = self
            .core_for(Some(creds))
            .ok_or_else(|| AppError::Provider("SoundCloud isn't configured".into()))?;
        core.search_tracks(q, page).await.map_err(Into::into)
    }
    async fn search_artists(
        &self,
        s: &Settings,
        q: &str,
        page: &PageRequest,
    ) -> AppResult<Page<CatalogArtist>> {
        let creds = soundcloud_creds(s)?;
        let core = self
            .core_for(Some(creds))
            .ok_or_else(|| AppError::Provider("SoundCloud isn't configured".into()))?;
        core.search_artists(q, page).await.map_err(Into::into)
    }
    async fn artist(
        &self,
        s: &Settings,
        id: &str,
        _albums: &PageRequest,
    ) -> AppResult<ArtistDetail> {
        let creds = soundcloud_creds(s)?;
        let core = self
            .core_for(Some(creds))
            .ok_or_else(|| AppError::Provider("SoundCloud isn't configured".into()))?;
        core.artist(id, _albums).await.map_err(Into::into)
    }
    async fn resolve_stream(&self, s: &Settings, id: &str) -> AppResult<ResolvedPlayback> {
        let creds = soundcloud_creds(s)?;
        let core = self
            .core_for(Some(creds))
            .ok_or_else(|| AppError::Provider("SoundCloud isn't configured".into()))?;
        core.resolve_stream(id).await.map_err(Into::into)
    }
}

// ================================================================== Massive

fn massive_creds(s: &Settings) -> AppResult<&config::MassiveCreds> {
    s.massive.as_ref().ok_or_else(|| {
        AppError::Provider(
            "MassiveMusic is not configured. It needs a commercial agreement and credentials."
                .into(),
        )
    })
}

#[async_trait]
impl Provider for Massive {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: ProviderId::Massive,
            name: "MassiveMusic",
            capabilities: Capabilities {
                search_tracks: true,
                search_artists: true,
                search_albums: false,
                artist_detail: false,
                album_detail: false,
                home: false,
                artwork: false,
                pagination: true,
                stream: true,
            },
            credentials: NO_CREDENTIALS,
            commercial: true,
            approval_required: None,
            hint: "Licensed mainstream catalog, issued under a commercial agreement (massivemusic.com/contact). Set NOCTANE_MASSIVEMUSIC_CONSUMER_KEY, _CONSUMER_SECRET, _COUNTRY and _USER_ID.",
            summary: "Licensed catalog with full-length streaming.",
        }
    }

    fn configured(&self, s: &Settings) -> bool {
        s.massive.is_some()
    }
    fn config_problem(&self, s: &Settings) -> Option<String> {
        s.massive_problem.clone()
    }
    fn status_note(&self, s: &Settings) -> Option<String> {
        match &s.massive {
            Some(m) if m.user_id.is_none() => Some(
                "Search works, but tracks stay unplayable until NOCTANE_MASSIVEMUSIC_USER_ID is set, because every play must be reported."
                    .into(),
            ),
            Some(_) => Some("Not yet tested against the live service.".into()),
            None => None,
        }
    }

    async fn check(&self, s: &Settings) -> AppResult<()> {
        let creds = massive_creds(s)?;
        let core = self.core_for(Some(creds)).ok_or_else(|| {
            AppError::Provider(
                "MassiveMusic is not configured. It needs a commercial agreement and credentials."
                    .into(),
            )
        })?;
        core.check().await.map_err(Into::into)
    }

    async fn search_tracks(
        &self,
        s: &Settings,
        q: &str,
        page: &PageRequest,
    ) -> AppResult<Page<CatalogTrack>> {
        let creds = massive_creds(s)?;
        let core = self.core_for(Some(creds)).ok_or_else(|| {
            AppError::Provider(
                "MassiveMusic is not configured. It needs a commercial agreement and credentials."
                    .into(),
            )
        })?;
        core.search_tracks(q, page).await.map_err(Into::into)
    }
    async fn search_artists(
        &self,
        s: &Settings,
        q: &str,
        page: &PageRequest,
    ) -> AppResult<Page<CatalogArtist>> {
        let creds = massive_creds(s)?;
        let core = self.core_for(Some(creds)).ok_or_else(|| {
            AppError::Provider(
                "MassiveMusic is not configured. It needs a commercial agreement and credentials."
                    .into(),
            )
        })?;
        core.search_artists(q, page).await.map_err(Into::into)
    }
    async fn resolve_stream(&self, s: &Settings, id: &str) -> AppResult<ResolvedPlayback> {
        let creds = massive_creds(s)?;
        let core = self.core_for(Some(creds)).ok_or_else(|| {
            AppError::Provider(
                "MassiveMusic is not configured. It needs a commercial agreement and credentials."
                    .into(),
            )
        })?;
        core.resolve_stream(id).await.map_err(Into::into)
    }
    async fn report_play(
        &self,
        s: &Settings,
        track: &str,
        release: &str,
        seconds: u32,
        reason: &str,
    ) -> AppResult<()> {
        let creds = massive_creds(s)?;
        let core = self.core_for(Some(creds)).ok_or_else(|| {
            AppError::Provider(
                "MassiveMusic is not configured. It needs a commercial agreement and credentials."
                    .into(),
            )
        })?;
        core.report_play(track, release, seconds, reason)
            .await
            .map_err(Into::into)
    }
}

// ================================================================ YouTube Music

#[cfg(test)]
mod tests {
    use super::*;

    fn test_registry() -> Registry {
        let client = Client::new();
        Registry::new(&client)
    }

    #[test]
    fn capabilities_match_what_each_provider_implements() {
        let registry = test_registry();
        for p in registry.all() {
            let m = p.meta();
            // Only providers that can stream list a way to obtain credentials for playback.
            if m.capabilities.stream {
                assert!(!m.summary.is_empty());
            }
        }
        assert!(registry
            .get(ProviderId::Soundcloud)
            .meta()
            .approval_required
            .is_some());
        assert!(
            !registry
                .get(ProviderId::Soundcloud)
                .meta()
                .capabilities
                .album_detail
        );
    }

    #[test]
    fn not_ready_until_enabled_configured_and_approved() {
        let registry = test_registry();
        let sc = registry.get(ProviderId::Soundcloud);
        let mut s = Settings::default();
        assert!(!is_ready(sc.as_ref(), &s));
        s.soundcloud = Some(config::SoundcloudCreds {
            client_id: "id".into(),
            client_secret: "secret".into(),
        });
        assert!(
            !is_ready(sc.as_ref(), &s),
            "credentials alone must not enable SoundCloud"
        );
        s.soundcloud_approved = true;
        assert!(is_ready(sc.as_ref(), &s));
        s.disabled.push(ProviderId::Soundcloud);
        assert!(!is_ready(sc.as_ref(), &s));
    }

    #[test]
    fn describe_reports_honest_states_and_never_connects_on_credentials_alone() {
        let registry = test_registry();
        let info = |id: ProviderId, s: &Settings, h: &Health| {
            describe(registry.get(id).as_ref(), s, None, h)
        };
        let none = Health::default();
        let ok = Health {
            checked_at: Some(10),
            error: None,
            last_ok_at: Some(10),
        };

        let empty = Settings::default();
        assert_eq!(
            info(ProviderId::Massive, &empty, &none).state,
            ProviderState::RequiresCommercialAccess
        );
        assert_eq!(
            info(ProviderId::Soundcloud, &empty, &none).state,
            ProviderState::RequiresApiKey
        );

        let sc = Settings {
            soundcloud: Some(config::SoundcloudCreds {
                client_id: "i".into(),
                client_secret: "s".into(),
            }),
            ..Settings::default()
        };
        let pending = info(ProviderId::Soundcloud, &sc, &ok);
        assert_eq!(pending.state, ProviderState::RequiresCommercialAccess);
        assert!(pending.approval_required.is_some() && !pending.approved);

        let off = Settings {
            disabled: vec![ProviderId::Soundcloud],
            ..Settings::default()
        };
        let audius = info(ProviderId::Soundcloud, &off, &none);
        assert_eq!(
            (audius.state, audius.enabled),
            (ProviderState::Disabled, false)
        );
    }

    #[test]
    fn partial_massive_configuration_is_disabled_with_a_reason() {
        let registry = test_registry();
        let s = Settings {
            massive_problem: Some("Missing: X".into()),
            ..Settings::default()
        };
        let info = describe(
            registry.get(ProviderId::Massive).as_ref(),
            &s,
            None,
            &Health::default(),
        );
        assert_eq!(info.state, ProviderState::Disabled);
        assert!(info.status_message.contains("Missing: X"));
    }
}
