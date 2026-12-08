//! Links metadata-only tracks (from MusicBrainz) to a playable recording at another
//! provider. A link is made only when the evidence is strong: an equal ISRC, or the
//! same normalized title and artist with durations within a few seconds (the rule in
//! `dedupe::same_recording`). A shared title alone is never enough, so remixes,
//! covers and live versions are left unmatched rather than guessed.

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use std::sync::Arc;

use super::config::Settings;
use super::model::*;
use super::provider::Provider;

pub use noctane_music_core::catalog::matcher::best_match;

const LOOKUPS_AT_ONCE: usize = 4;
const CANDIDATES_PER_PROVIDER: u32 = 10;

#[derive(Clone)]
pub struct Matcher {
    /// Providers that can search tracks and stream them.
    pub providers: Vec<Arc<dyn Provider>>,
    pub settings: Settings,
}

impl Matcher {
    async fn candidates(&self, target: &CatalogTrack) -> Vec<CatalogTrack> {
        let artist = target.artist_name.clone().unwrap_or_default();
        let query = format!("{artist} {}", target.title).trim().to_string();
        let page = PageRequest::first(CANDIDATES_PER_PROVIDER);
        let answers = futures_util::future::join_all(
            self.providers
                .iter()
                .map(|p| async { p.search_tracks(&self.settings, &query, &page).await }),
        )
        .await;
        // One provider failing only removes its candidates.
        answers
            .into_iter()
            .flat_map(|a| a.map(|p| p.items).unwrap_or_default())
            .collect()
    }

    /// Replaces each track with its playable counterpart where one exists; the rest
    /// stay metadata-only.
    pub async fn link(&self, tracks: Vec<CatalogTrack>) -> Vec<CatalogTrack> {
        let permits = Arc::new(Semaphore::new(LOOKUPS_AT_ONCE));
        let mut tasks = JoinSet::new();
        for (index, track) in tracks.iter().cloned().enumerate() {
            let (this, permits) = (self.clone(), permits.clone());
            tasks.spawn(async move {
                let _permit = permits.acquire_owned().await;
                let found = best_match(&track, &this.candidates(&track).await);
                (index, found)
            });
        }
        let mut out = tracks;
        while let Some(done) = tasks.join_next().await {
            if let Ok((index, Some(linked))) = done {
                out[index] = linked;
            }
        }
        out
    }
}
