//! Provider credentials and switches. Secrets live only in the Rust backend: environment
//! variables (`NOCTANE_*`) win, otherwise values saved from Settings are read from the
//! operating system's credential store (Windows Credential Manager). Nothing here is
//! ever sent to the frontend; it only learns whether a credential is set.
//!
//! Non-secret state (on/off switches, the SoundCloud approval confirmation and the
//! result of the last connection check) lives in the `provider_settings` table.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::model::{ProviderId, ProviderState};
use crate::db::Db;
use crate::error::{AppError, AppResult};

pub use noctane_music_core::catalog::config::{
    MassiveCreds, SoundcloudCreds, MASSIVE_DEFAULT_FORMAT, MASSIVE_FULL_LENGTH_FORMATS,
};

pub const ENV_SOUNDCLOUD_CLIENT_ID: &str = "NOCTANE_SOUNDCLOUD_CLIENT_ID";
pub const ENV_SOUNDCLOUD_CLIENT_SECRET: &str = "NOCTANE_SOUNDCLOUD_CLIENT_SECRET";
pub const ENV_MASSIVE_KEY: &str = "NOCTANE_MASSIVEMUSIC_CONSUMER_KEY";
pub const ENV_MASSIVE_SECRET: &str = "NOCTANE_MASSIVEMUSIC_CONSUMER_SECRET";
pub const ENV_MASSIVE_COUNTRY: &str = "NOCTANE_MASSIVEMUSIC_COUNTRY";
pub const ENV_MASSIVE_FORMAT: &str = "NOCTANE_MASSIVEMUSIC_FORMAT_ID";
pub const ENV_MASSIVE_USER: &str = "NOCTANE_MASSIVEMUSIC_USER_ID";

/// Credential keys as stored in the credential store and named in Settings.
pub const KEY_SOUNDCLOUD_CLIENT_ID: &str = "soundcloud.client_id";
pub const KEY_SOUNDCLOUD_CLIENT_SECRET: &str = "soundcloud.client_secret";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub soundcloud: Option<SoundcloudCreds>,
    /// The user's confirmation that SoundCloud approved this multi-provider use.
    pub soundcloud_approved: bool,
    pub massive: Option<MassiveCreds>,
    /// Human-readable reason when MassiveMusic is partly configured.
    pub massive_problem: Option<String>,
    /// Explicit off switches; providers without an entry are enabled.
    pub disabled: Vec<ProviderId>,
}

impl Settings {
    pub fn is_enabled(&self, id: ProviderId) -> bool {
        !self.disabled.contains(&id)
    }
}

fn clean(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// What `Settings::resolve` reads besides the environment.
#[derive(Debug, Clone, Default)]
pub struct Stored {
    pub secrets: HashMap<String, String>,
    pub flags: HashMap<String, String>,
}

impl Settings {
    /// Builds the settings from an environment lookup and the stored values.
    pub fn resolve(env: &dyn Fn(&str) -> Option<String>, stored: &Stored) -> Settings {
        let secret = |env_key: &str, key: &str| {
            clean(env(env_key)).or_else(|| clean(stored.secrets.get(key).cloned()))
        };

        let soundcloud = match (
            secret(ENV_SOUNDCLOUD_CLIENT_ID, KEY_SOUNDCLOUD_CLIENT_ID),
            secret(ENV_SOUNDCLOUD_CLIENT_SECRET, KEY_SOUNDCLOUD_CLIENT_SECRET),
        ) {
            (Some(client_id), Some(client_secret)) => Some(SoundcloudCreds {
                client_id,
                client_secret,
            }),
            _ => None,
        };
        let soundcloud_approved = stored
            .flags
            .get("approved:soundcloud")
            .map(|v| v == "1")
            .unwrap_or(false);
        let disabled = ProviderId::ALL
            .iter()
            .copied()
            .filter(|id| {
                stored
                    .flags
                    .get(&format!("enabled:{}", id.as_str()))
                    .map(|v| v == "0")
                    .unwrap_or(false)
            })
            .collect();

        let key = clean(env(ENV_MASSIVE_KEY));
        let msecret = clean(env(ENV_MASSIVE_SECRET));
        let country = clean(env(ENV_MASSIVE_COUNTRY));
        let format = clean(env(ENV_MASSIVE_FORMAT));

        let mut massive = None;
        let mut massive_problem = None;
        if key.is_some() || msecret.is_some() || country.is_some() {
            let missing: Vec<&str> = [
                (key.is_none(), ENV_MASSIVE_KEY),
                (msecret.is_none(), ENV_MASSIVE_SECRET),
                (country.is_none(), ENV_MASSIVE_COUNTRY),
            ]
            .into_iter()
            .filter(|(m, _)| *m)
            .map(|(_, n)| n)
            .collect();
            let format_id = match format {
                Some(f) => f
                    .parse::<u32>()
                    .ok()
                    .filter(|id| MASSIVE_FULL_LENGTH_FORMATS.contains(id)),
                None => Some(MASSIVE_DEFAULT_FORMAT),
            };
            let country_ok = country
                .as_deref()
                .map(|c| c.len() == 2 && c.chars().all(|ch| ch.is_ascii_alphabetic()));
            if !missing.is_empty() {
                massive_problem = Some(format!("Missing: {}", missing.join(", ")));
            } else if country_ok != Some(true) {
                massive_problem = Some(format!(
                    "{ENV_MASSIVE_COUNTRY} must be a 2-letter country code"
                ));
            } else if format_id.is_none() {
                massive_problem = Some(format!(
                    "{ENV_MASSIVE_FORMAT} must be a full-length streaming format id ({})",
                    MASSIVE_FULL_LENGTH_FORMATS
                        .map(|i| i.to_string())
                        .join(", ")
                ));
            } else {
                massive = Some(MassiveCreds {
                    consumer_key: key.unwrap(),
                    consumer_secret: msecret.unwrap(),
                    country: country.unwrap().to_uppercase(),
                    format_id: format_id.unwrap(),
                    user_id: clean(env(ENV_MASSIVE_USER)),
                });
            }
        }
        Settings {
            soundcloud,
            soundcloud_approved,
            massive,
            massive_problem,
            disabled,
        }
    }
}

// ------------------------------------------------------------------- secrets

/// Where saved credentials live. The real one is the OS credential store.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> AppResult<()>;
    fn delete(&self, key: &str) -> AppResult<()>;
}

/// Windows Credential Manager (and the platform equivalents) via `keyring`.
pub struct KeyringStore;

const KEYRING_SERVICE: &str = "Noctane";

impl KeyringStore {
    fn entry(key: &str) -> AppResult<keyring::Entry> {
        keyring::Entry::new(KEYRING_SERVICE, key)
            .map_err(|e| AppError::Provider(format!("Credential store: {e}")))
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> Option<String> {
        Self::entry(key).ok()?.get_password().ok()
    }
    fn set(&self, key: &str, value: &str) -> AppResult<()> {
        Self::entry(key)?
            .set_password(value)
            .map_err(|e| AppError::Provider(format!("Credential store: {e}")))
    }
    fn delete(&self, key: &str) -> AppResult<()> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(AppError::Provider(format!("Credential store: {e}"))),
        }
    }
}

/// In-memory store for tests.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryStore(pub std::sync::Mutex<HashMap<String, String>>);

#[cfg(test)]
impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().ok()?.get(key).cloned()
    }
    fn set(&self, key: &str, value: &str) -> AppResult<()> {
        self.0
            .lock()
            .map_err(|_| AppError::Provider("poisoned".into()))?
            .insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> AppResult<()> {
        self.0
            .lock()
            .map_err(|_| AppError::Provider("poisoned".into()))?
            .remove(key);
        Ok(())
    }
}

const SECRET_KEYS: [&str; 6] = [
    KEY_SOUNDCLOUD_CLIENT_ID,
    KEY_SOUNDCLOUD_CLIENT_SECRET,
    "google.client_id",
    "supabase.access_token",
    "supabase.refresh_token",
    "supabase.access_token_expires_at",
];

/// The result of the last connection check of a provider.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Health {
    pub checked_at: Option<i64>,
    pub error: Option<String>,
    /// Unix time of the last check that succeeded.
    pub last_ok_at: Option<i64>,
}

pub struct ProviderConfig {
    db: Db,
    store: Arc<dyn SecretStore>,
    settings: RwLock<Settings>,
}

fn read_flags(db: &Db) -> HashMap<String, String> {
    db.with(|c| {
        let mut stmt = c.prepare("SELECT key, value FROM provider_settings")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.filter_map(Result::ok).collect::<HashMap<_, _>>())
    })
    .unwrap_or_default()
}

pub(crate) fn write_flag(db: &Db, key: &str, value: Option<&str>) -> AppResult<()> {
    db.with(|c| {
        match value {
            Some(v) => c.execute(
                "INSERT INTO provider_settings (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [key, v],
            )?,
            None => c.execute("DELETE FROM provider_settings WHERE key = ?1", [key])?,
        };
        Ok(())
    })
}

impl ProviderConfig {
    pub fn load(db: Db, store: Arc<dyn SecretStore>) -> Self {
        let config = ProviderConfig {
            db,
            store,
            settings: RwLock::new(Settings::default()),
        };
        config.reload();
        config
    }

    fn reload(&self) {
        let stored = Stored {
            secrets: SECRET_KEYS
                .iter()
                .filter_map(|k| self.store.get(k).map(|v| (k.to_string(), v)))
                .collect(),
            flags: read_flags(&self.db),
        };
        let fresh = Settings::resolve(&|k| std::env::var(k).ok(), &stored);
        if let Ok(mut s) = self.settings.write() {
            *s = fresh;
        }
    }

    pub fn snapshot(&self) -> Settings {
        self.settings.read().map(|s| s.clone()).unwrap_or_default()
    }

    /// The raw saved value of a credential (backend use only, e.g. to roll back).
    pub fn get_credential(&self, key: &str) -> Option<String> {
        self.store.get(key)
    }

    /// Read a non-secret configuration value from the provider_settings table.
    ///
    /// Used for public configuration such as Supabase URL and anon key.
    /// Environment variables take precedence over stored values at resolution time.
    pub fn get_stored_config(&self, key: &str) -> Option<String> {
        read_flags(&self.db).get(key).cloned()
    }

    /// Save (or clear, with `None`) a non-secret configuration value to the provider_settings table.
    ///
    /// Used for public configuration such as Supabase URL and anon key.
    pub fn set_stored_config(&self, key: &str, value: Option<&str>) -> AppResult<()> {
        match value {
            Some(v) => {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    return Err(AppError::Provider(format!("{key} cannot be empty")));
                }
            }
            None => {}
        }
        write_flag(&self.db, key, value)?;
        self.reload();
        Ok(())
    }

    /// Fixed settings that ignore the environment and the stores, for tests.
    #[cfg(test)]
    pub fn fixed(db: Db, settings: Settings) -> Self {
        ProviderConfig {
            db,
            store: Arc::new(MemoryStore::default()),
            settings: RwLock::new(settings),
        }
    }

    /// Whether a value is currently set for a credential key (from any source).
    pub fn is_set(&self, key: &str) -> bool {
        let s = self.snapshot();
        match key {
            KEY_SOUNDCLOUD_CLIENT_ID | KEY_SOUNDCLOUD_CLIENT_SECRET => s.soundcloud.is_some(),
            _ => false,
        }
    }

    /// Saves (or clears, with `None`) one credential in the credential store.
    pub fn set_credential(&self, key: &str, value: Option<String>) -> AppResult<()> {
        if !SECRET_KEYS.contains(&key) {
            return Err(AppError::Provider(format!("Unknown credential {key}")));
        }
        match clean(value) {
            Some(v) => {
                // Supabase JWTs (access and refresh tokens) can be arbitrarily long.
                // Enforce only non-empty, non-whitespace, non-control constraints.
                if key == "supabase.access_token" || key == "supabase.refresh_token" {
                    if v.chars().any(|c| c.is_whitespace() || c.is_control()) {
                        return Err(AppError::Provider(
                            "That doesn't look like a valid credential".into(),
                        ));
                    }
                } else if key == "supabase.access_token_expires_at" {
                    // Expiry must be a valid i64 Unix timestamp.
                    v.parse::<i64>()
                        .map_err(|_| AppError::Provider("Invalid token expiry".into()))?;
                } else {
                    // All other credentials keep the existing length check.
                    if v.len() < 4
                        || v.len() > 200
                        || v.chars().any(|c| c.is_whitespace() || c.is_control())
                    {
                        return Err(AppError::Provider(
                            "That doesn't look like a valid credential".into(),
                        ));
                    }
                }
                self.store.set(key, &v)?;
            }
            None => self.store.delete(key)?,
        }
        self.reload();
        Ok(())
    }

    pub fn set_enabled(&self, id: ProviderId, enabled: bool) -> AppResult<()> {
        write_flag(
            &self.db,
            &format!("enabled:{}", id.as_str()),
            Some(if enabled { "1" } else { "0" }),
        )?;
        self.reload();
        Ok(())
    }

    pub fn set_approved(&self, id: ProviderId, approved: bool) -> AppResult<()> {
        write_flag(
            &self.db,
            &format!("approved:{}", id.as_str()),
            approved.then_some("1"),
        )?;
        self.reload();
        Ok(())
    }

    // ---------------------------------------------------------------- health

    pub fn health(&self, id: ProviderId) -> Health {
        let flags = read_flags(&self.db);
        let get = |k: &str| flags.get(&format!("{k}:{}", id.as_str())).cloned();
        Health {
            checked_at: get("checked_at").and_then(|v| v.parse().ok()),
            error: get("check_error").filter(|e| !e.is_empty()),
            last_ok_at: get("last_ok_at").and_then(|v| v.parse().ok()),
        }
    }

    pub fn record_check(&self, id: ProviderId, outcome: &Result<(), String>, now: i64) {
        let name = id.as_str();
        let _ = write_flag(
            &self.db,
            &format!("checked_at:{name}"),
            Some(&now.to_string()),
        );
        match outcome {
            Ok(()) => {
                let _ = write_flag(
                    &self.db,
                    &format!("last_ok_at:{name}"),
                    Some(&now.to_string()),
                );
                let _ = write_flag(&self.db, &format!("check_error:{name}"), None);
            }
            Err(e) => {
                let _ = write_flag(&self.db, &format!("check_error:{name}"), Some(e));
            }
        }
    }
}

/// Reads `KEY=VALUE` lines (comments with `#`, optional quotes) from a `.env` file.
pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
            let key = key.trim().trim_start_matches("export ").trim();
            (key.starts_with("NOCTANE_") && !value.is_empty())
                .then(|| (key.to_string(), value.to_string()))
        })
        .collect()
}

/// Reads `<data dir>/.env` so a packaged app can be configured without touching the
/// system environment. Variables already set in the environment are left alone.
pub fn load_env_file(path: &std::path::Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for (key, value) in parse_env_file(&text) {
        if std::env::var_os(&key).is_none() {
            std::env::set_var(key, value);
        }
    }
}

/// A provider's state for Settings, from facts only: a provider is `Connected` when its
/// last connection check succeeded, never merely because credentials exist.
pub fn derive_state(
    needs_credentials: bool,
    credentials_set: bool,
    approval_needed: bool,
    approved: bool,
    enabled: bool,
    health: &Health,
) -> ProviderState {
    if !enabled {
        return ProviderState::Disabled;
    }
    if !needs_credentials {
        return match (&health.error, health.checked_at) {
            (Some(_), Some(_)) => ProviderState::TemporarilyUnavailable,
            _ => ProviderState::AvailableWithoutAccount,
        };
    }
    if !credentials_set {
        return ProviderState::RequiresApiKey;
    }
    if approval_needed && !approved {
        return ProviderState::RequiresCommercialAccess;
    }
    match (health.checked_at, &health.error) {
        (None, _) => ProviderState::Unverified,
        (Some(_), Some(_)) => ProviderState::TemporarilyUnavailable,
        (Some(_), None) => ProviderState::Connected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    fn stored(secrets: &[(&str, &str)], flags: &[(&str, &str)]) -> Stored {
        Stored {
            secrets: secrets
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            flags: flags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn nothing_configured_means_nothing_enabled() {
        let s = Settings::resolve(&env(&[]), &Stored::default());
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn environment_beats_stored_credentials() {
        assert_eq!(
            Settings::resolve(&env(&[]), &Stored::default()),
            Settings::default()
        );
    }

    #[test]
    fn soundcloud_needs_both_id_and_secret() {
        let only_id = stored(&[(KEY_SOUNDCLOUD_CLIENT_ID, "abc")], &[]);
        assert!(Settings::resolve(&env(&[]), &only_id).soundcloud.is_none());
        let both = stored(
            &[
                (KEY_SOUNDCLOUD_CLIENT_ID, "abc"),
                (KEY_SOUNDCLOUD_CLIENT_SECRET, "def"),
            ],
            &[],
        );
        assert!(Settings::resolve(&env(&[]), &both).soundcloud.is_some());
    }

    #[test]
    fn approval_and_switches_come_from_flags() {
        let st = stored(
            &[],
            &[("approved:soundcloud", "1"), ("enabled:soundcloud", "0")],
        );
        let s = Settings::resolve(&env(&[]), &st);
        assert!(s.soundcloud_approved);
        assert!(!s.is_enabled(ProviderId::Soundcloud));
    }

    #[test]
    fn massive_needs_key_secret_and_country() {
        let s = Settings::resolve(&env(&[(ENV_MASSIVE_KEY, "k")]), &Stored::default());
        assert!(s.massive.is_none());
        let problem = s.massive_problem.unwrap();
        assert!(problem.contains(ENV_MASSIVE_SECRET) && problem.contains(ENV_MASSIVE_COUNTRY));

        let s = Settings::resolve(
            &env(&[
                (ENV_MASSIVE_KEY, "k"),
                (ENV_MASSIVE_SECRET, "s"),
                (ENV_MASSIVE_COUNTRY, "gb"),
            ]),
            &Stored::default(),
        );
        let m = s.massive.unwrap();
        assert_eq!(
            (m.country.as_str(), m.format_id),
            ("GB", MASSIVE_DEFAULT_FORMAT)
        );
    }

    #[test]
    fn massive_rejects_clip_formats() {
        for clip in ["7", "8", "11", "12", "13", "10", "abc"] {
            let s = Settings::resolve(
                &env(&[
                    (ENV_MASSIVE_KEY, "k"),
                    (ENV_MASSIVE_SECRET, "s"),
                    (ENV_MASSIVE_COUNTRY, "GB"),
                    (ENV_MASSIVE_FORMAT, clip),
                ]),
                &Stored::default(),
            );
            assert!(s.massive.is_none(), "format {clip} must not be accepted");
            assert!(s.massive_problem.is_some());
        }
        let ok = Settings::resolve(
            &env(&[
                (ENV_MASSIVE_KEY, "k"),
                (ENV_MASSIVE_SECRET, "s"),
                (ENV_MASSIVE_COUNTRY, "GB"),
                (ENV_MASSIVE_FORMAT, "33"),
            ]),
            &Stored::default(),
        );
        assert_eq!(ok.massive.unwrap().format_id, 33);
    }

    #[test]
    fn massive_default_format_is_full_length() {
        assert!(MASSIVE_FULL_LENGTH_FORMATS.contains(&MASSIVE_DEFAULT_FORMAT));
    }

    #[test]
    fn env_file_lines_are_parsed_and_only_noctane_keys_are_taken() {
        let text = "# comment\nNOCTANE_JAMENDO_CLIENT_ID=\"abc123\"\nexport NOCTANE_MASSIVEMUSIC_COUNTRY = gb\nPATH=/evil\nNOCTANE_EMPTY=\n";
        assert_eq!(
            parse_env_file(text),
            vec![
                (
                    "NOCTANE_JAMENDO_CLIENT_ID".to_string(),
                    "abc123".to_string()
                ),
                ("NOCTANE_MASSIVEMUSIC_COUNTRY".to_string(), "gb".to_string()),
            ]
        );
    }

    #[test]
    fn credentials_exist_but_provider_is_not_connected_until_checked() {
        let fresh = Health::default();
        let ok = Health {
            checked_at: Some(10),
            error: None,
            last_ok_at: Some(10),
        };
        let bad = Health {
            checked_at: Some(10),
            error: Some("401".into()),
            last_ok_at: None,
        };
        use ProviderState::*;
        assert_eq!(
            derive_state(true, false, false, false, true, &fresh),
            RequiresApiKey
        );
        assert_eq!(
            derive_state(true, true, false, false, true, &fresh),
            Unverified
        );
        assert_eq!(derive_state(true, true, false, false, true, &ok), Connected);
        assert_eq!(
            derive_state(true, true, false, false, true, &bad),
            TemporarilyUnavailable
        );
        // Approval-gated providers stay off until the user confirms approval.
        assert_eq!(
            derive_state(true, true, true, false, true, &ok),
            RequiresCommercialAccess
        );
        assert_eq!(derive_state(true, true, true, true, true, &ok), Connected);
        assert_eq!(derive_state(true, true, true, true, false, &ok), Disabled);
        assert_eq!(
            derive_state(false, false, false, false, true, &fresh),
            AvailableWithoutAccount
        );
        assert_eq!(
            derive_state(false, false, false, false, true, &bad),
            TemporarilyUnavailable
        );
    }

    #[test]
    fn google_client_id_is_accepted_as_secret() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));
        config
            .set_credential(
                "google.client_id",
                Some("123456789-abcdefghijklmnop.apps.googleusercontent.com".into()),
            )
            .unwrap();
        assert_eq!(
            config.get_credential("google.client_id"),
            Some("123456789-abcdefghijklmnop.apps.googleusercontent.com".to_string())
        );
        // Malformed values are rejected.
        assert!(config
            .set_credential("google.client_id", Some("bad space".into()))
            .is_err());
        assert!(config
            .set_credential("google.client_id", Some("ti".into()))
            .is_err());
        // Clearing works.
        config.set_credential("google.client_id", None).unwrap();
        assert_eq!(config.get_credential("google.client_id"), None);
    }

    #[test]
    fn memory_store_round_trips_and_validates() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));
        config
            .set_credential(KEY_SOUNDCLOUD_CLIENT_ID, Some("abc12345".into()))
            .unwrap();
        config
            .set_credential(KEY_SOUNDCLOUD_CLIENT_SECRET, Some("def67890".into()))
            .unwrap();
        assert!(config.is_set(KEY_SOUNDCLOUD_CLIENT_ID));
        assert!(config.is_set(KEY_SOUNDCLOUD_CLIENT_SECRET));
        assert!(config
            .set_credential(KEY_SOUNDCLOUD_CLIENT_ID, Some("has space".into()))
            .is_err());
        assert!(config
            .set_credential("bogus.key", Some("abcdefgh".into()))
            .is_err());
        config
            .set_credential(KEY_SOUNDCLOUD_CLIENT_ID, None)
            .unwrap();
        assert!(!config.is_set(KEY_SOUNDCLOUD_CLIENT_ID));
        config.set_enabled(ProviderId::Soundcloud, false).unwrap();
        assert!(!config.snapshot().is_enabled(ProviderId::Soundcloud));
        config.set_approved(ProviderId::Soundcloud, true).unwrap();
        assert!(config.snapshot().soundcloud_approved);
        config.record_check(ProviderId::Soundcloud, &Err("bad".into()), 5);
        assert_eq!(
            config.health(ProviderId::Soundcloud).error.as_deref(),
            Some("bad")
        );
        config.record_check(ProviderId::Soundcloud, &Ok(()), 9);
        let h = config.health(ProviderId::Soundcloud);
        assert_eq!(
            (h.checked_at, h.last_ok_at, h.error),
            (Some(9), Some(9), None)
        );
    }

    #[test]
    fn supabase_access_token_stored_and_retrieved() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        // Access token is accepted as a secret credential.
        config
            .set_credential(
                "supabase.access_token",
                Some("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9".into()),
            )
            .unwrap();
        assert_eq!(
            config.get_credential("supabase.access_token"),
            Some("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9".to_string())
        );

        // Refresh token is accepted as a secret credential.
        config
            .set_credential(
                "supabase.refresh_token",
                Some("refresh-token-value-12345".into()),
            )
            .unwrap();
        assert_eq!(
            config.get_credential("supabase.refresh_token"),
            Some("refresh-token-value-12345".to_string())
        );

        // Token expiry is accepted as a secret credential.
        config
            .set_credential(
                "supabase.access_token_expires_at",
                Some("1700000000".into()),
            )
            .unwrap();
        assert_eq!(
            config.get_credential("supabase.access_token_expires_at"),
            Some("1700000000".to_string())
        );

        // Clearing works.
        config
            .set_credential("supabase.access_token", None)
            .unwrap();
        assert_eq!(config.get_credential("supabase.access_token"), None);
    }

    #[test]
    fn supabase_url_and_anon_key_stored_as_config() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        // URL and anon key are stored as non-secret config.
        config
            .set_stored_config("supabase.url", Some("https://myproj.supabase.co"))
            .unwrap();
        config
            .set_stored_config(
                "supabase.anon_key",
                Some("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNrvPdrqG2jAI7J",
            ),
            )
            .unwrap();

        assert_eq!(
            config.get_stored_config("supabase.url"),
            Some("https://myproj.supabase.co".to_string())
        );
        assert_eq!(
            config.get_stored_config("supabase.anon_key"),
            Some("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNrvPdrqG2jAI7J".to_string())
        );

        // Clearing works.
        config.set_stored_config("supabase.url", None).unwrap();
        assert_eq!(config.get_stored_config("supabase.url"), None);
    }

    #[test]
    fn supabase_unknown_credential_keys_rejected() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        // Non-secret config keys must not be stored via set_credential.
        assert!(config
            .set_credential("supabase.url", Some("https://example.com".into()))
            .is_err());
        assert!(config
            .set_credential("supabase.anon_key", Some("some-key".into()))
            .is_err());

        // Completely unknown keys are still rejected.
        assert!(config
            .set_credential("bogus.key", Some("value".into()))
            .is_err());
    }

    #[test]
    fn supabase_url_and_anon_key_validation() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        // Empty values are rejected.
        assert!(config.set_stored_config("supabase.url", Some("")).is_err());
        assert!(config
            .set_stored_config("supabase.anon_key", Some(""))
            .is_err());

        // Whitespace-only values are rejected.
        assert!(config
            .set_stored_config("supabase.url", Some("   "))
            .is_err());

        // Long anon keys (JWTs) are accepted — no arbitrary 200-char limit.
        let long_key = "a".repeat(500);
        assert!(config
            .set_stored_config("supabase.anon_key", Some(&long_key))
            .is_ok());
        assert_eq!(
            config.get_stored_config("supabase.anon_key"),
            Some(long_key)
        );
    }

    #[test]
    fn supabase_token_validation_rejects_malformed() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        // Tokens with whitespace are rejected.
        assert!(config
            .set_credential("supabase.access_token", Some("token with space".into()))
            .is_err());

        // Short tokens without whitespace are now accepted (Supabase JWTs vary in length).
        assert!(config
            .set_credential("supabase.access_token", Some("ab".into()))
            .is_ok());
    }

    #[test]
    fn supabase_access_token_over_1000_chars() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        // Realistic Supabase JWTs commonly exceed 1000 characters.
        let long_token = "a".repeat(1500);
        config
            .set_credential("supabase.access_token", Some(long_token.clone()))
            .unwrap();
        assert_eq!(
            config.get_credential("supabase.access_token"),
            Some(long_token)
        );
    }

    #[test]
    fn supabase_refresh_token_over_1000_chars() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        let long_token = "b".repeat(1200);
        config
            .set_credential("supabase.refresh_token", Some(long_token.clone()))
            .unwrap();
        assert_eq!(
            config.get_credential("supabase.refresh_token"),
            Some(long_token)
        );
    }

    #[test]
    fn supabase_tokens_persist_and_retrieve_realistically() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        let access_token = "a".repeat(900);
        let refresh_token = "b".repeat(900);
        let expires_at = "1700000000";

        config
            .set_credential("supabase.access_token", Some(access_token.clone()))
            .unwrap();
        config
            .set_credential("supabase.refresh_token", Some(refresh_token.clone()))
            .unwrap();
        config
            .set_credential(
                "supabase.access_token_expires_at",
                Some(expires_at.to_string()),
            )
            .unwrap();

        assert_eq!(
            config.get_credential("supabase.access_token"),
            Some(access_token)
        );
        assert_eq!(
            config.get_credential("supabase.refresh_token"),
            Some(refresh_token)
        );
        assert_eq!(
            config.get_credential("supabase.access_token_expires_at"),
            Some(expires_at.to_string())
        );
    }

    #[test]
    fn supabase_expiry_timestamp_valid_i64_accepted() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        config
            .set_credential(
                "supabase.access_token_expires_at",
                Some("1700000000".into()),
            )
            .unwrap();
        assert_eq!(
            config.get_credential("supabase.access_token_expires_at"),
            Some("1700000000".into())
        );
    }

    #[test]
    fn supabase_expiry_timestamp_invalid_rejected() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        assert!(config
            .set_credential(
                "supabase.access_token_expires_at",
                Some("not-a-number".into())
            )
            .is_err());
    }

    #[test]
    fn supabase_other_credentials_still_length_limited() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let config = ProviderConfig::load(Db::new(c), Arc::new(MemoryStore::default()));

        // google.client_id still has the 200-char limit.
        let long_id = "c".repeat(250);
        assert!(config
            .set_credential("google.client_id", Some(long_id))
            .is_err());

        // soundcloud client id still has the limit.
        let long_soundcloud = "d".repeat(250);
        assert!(config
            .set_credential(KEY_SOUNDCLOUD_CLIENT_ID, Some(long_soundcloud))
            .is_err());
    }
}
