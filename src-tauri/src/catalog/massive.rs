use std::sync::{Arc, RwLock};

use reqwest::Client;

use noctane_music_core::catalog::config::MassiveCreds;
use noctane_music_core::catalog::massive::MassiveProvider;
use noctane_music_core::catalog::provider::NoopLogger;

#[derive(Clone)]
pub struct Massive {
    client: Client,
    core: Arc<RwLock<Option<Arc<MassiveProvider>>>>,
    creds: Arc<RwLock<Option<MassiveCreds>>>,
}

impl Massive {
    pub fn new(client: Client) -> Self {
        Massive {
            client,
            core: Arc::new(RwLock::new(None)),
            creds: Arc::new(RwLock::new(None)),
        }
    }

    fn sync_core(&self, current: Option<&MassiveCreds>) -> Option<Arc<MassiveProvider>> {
        {
            let stored_creds = self.creds.read().expect("massive creds lock poisoned");
            let stored_core = self.core.read().expect("massive core lock poisoned");
            if stored_creds.as_ref() == current {
                return stored_core.clone();
            }
        }

        let mut stored_creds = self.creds.write().expect("massive creds lock poisoned");
        let mut stored_core = self.core.write().expect("massive core lock poisoned");
        if stored_creds.as_ref() == current {
            return stored_core.clone();
        }

        *stored_creds = current.cloned();
        *stored_core = current.map(|creds| {
            Arc::new(MassiveProvider::new(
                self.client.clone(),
                creds.clone(),
                concat!(
                    "Noctane/",
                    env!("CARGO_PKG_VERSION"),
                    " (desktop music player)"
                ),
                concat!("Noctane/", env!("CARGO_PKG_VERSION")),
                Arc::new(NoopLogger),
            ))
        });
        stored_core.clone()
    }

    pub fn core_for(&self, creds: Option<&MassiveCreds>) -> Option<Arc<MassiveProvider>> {
        self.sync_core(creds)
    }
}
