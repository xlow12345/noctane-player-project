use std::sync::{Arc, RwLock};

use reqwest::Client;

use noctane_music_core::catalog::config::SoundcloudCreds;
use noctane_music_core::catalog::provider::NoopLogger;
use noctane_music_core::catalog::soundcloud::SoundcloudProvider;

#[derive(Clone)]
pub struct Soundcloud {
    client: Client,
    core: Arc<RwLock<Option<Arc<SoundcloudProvider>>>>,
    creds: Arc<RwLock<Option<SoundcloudCreds>>>,
}

impl Soundcloud {
    pub fn new(client: Client) -> Self {
        Soundcloud {
            client,
            core: Arc::new(RwLock::new(None)),
            creds: Arc::new(RwLock::new(None)),
        }
    }

    fn sync_core(&self, current: Option<&SoundcloudCreds>) -> Option<Arc<SoundcloudProvider>> {
        {
            let stored_creds = self.creds.read().expect("soundcloud creds lock poisoned");
            let stored_core = self.core.read().expect("soundcloud core lock poisoned");
            if stored_creds.as_ref() == current {
                return stored_core.clone();
            }
        }

        let mut stored_creds = self.creds.write().expect("soundcloud creds lock poisoned");
        let mut stored_core = self.core.write().expect("soundcloud core lock poisoned");
        if stored_creds.as_ref() == current {
            return stored_core.clone();
        }

        *stored_creds = current.cloned();
        *stored_core = current.map(|creds| {
            Arc::new(SoundcloudProvider::new(
                self.client.clone(),
                creds.clone(),
                Arc::new(NoopLogger),
            ))
        });
        stored_core.clone()
    }

    pub fn core_for(&self, creds: Option<&SoundcloudCreds>) -> Option<Arc<SoundcloudProvider>> {
        self.sync_core(creds)
    }
}
