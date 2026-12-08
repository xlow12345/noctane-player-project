//! Discord Rich Presence state and background auto-connect task.
//! The Discord types live here so that `discord::commands` and `discord::client`
//! can import them without depending on the YouTube Music adapter.

use tauri::Manager;

/// Noctane's shared Discord Application ID.
pub const DISCORD_CLIENT_ID: &str = "1569339018477309992";

/// Connection status reported to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DiscordConnectionStatus {
    Disconnected,
    DiscordNotRunning,
    ConnectionFailed,
    Connected,
}

/// Discord Rich Presence settings. Stored in provider_settings as JSON under
/// key "discord.settings". client_id is intentionally absent -- it is the
/// build-time constant above.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscordSettings {
    pub enabled: bool,
    pub show_title: bool,
    pub show_artist: bool,
    pub show_album: bool,
    pub show_artwork: bool,
    pub show_noctane_logo: bool,
    pub show_timestamps: bool,
    pub show_status: bool,
    pub custom_details: String,
    pub custom_state: String,
    pub display_mode: String,
    pub hide_local_files: bool,
    pub hide_youtube_music: bool,
    pub use_album_artwork: bool,
    pub use_noctane_branding: bool,
}

impl Default for DiscordSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_title: true,
            show_artist: true,
            show_album: true,
            show_artwork: true,
            show_noctane_logo: false,
            show_timestamps: true,
            show_status: true,
            custom_details: String::new(),
            custom_state: String::new(),
            display_mode: "current_track".to_string(),
            hide_local_files: false,
            hide_youtube_music: false,
            use_album_artwork: true,
            use_noctane_branding: false,
        }
    }
}

/// Discord client state, managed as Tauri state.
pub struct DiscordManager {
    pub client: tokio::sync::Mutex<Option<client::DiscordClient>>,
    pub settings: tokio::sync::RwLock<DiscordSettings>,
    pub status: tokio::sync::RwLock<DiscordConnectionStatus>,
}

impl DiscordManager {
    pub fn new() -> Self {
        DiscordManager {
            client: tokio::sync::Mutex::new(None),
            settings: tokio::sync::RwLock::new(DiscordSettings::default()),
            status: tokio::sync::RwLock::new(DiscordConnectionStatus::Disconnected),
        }
    }

    /// Attempt one IPC connection; updates `status`.
    pub async fn try_connect(&self) {
        let result = self.connect_once().await;
        let mut status = self.status.write().await;
        match result {
            Ok(()) => *status = DiscordConnectionStatus::Connected,
            Err(e) if e.contains("not running") => {
                *status = DiscordConnectionStatus::DiscordNotRunning
            }
            _ => *status = DiscordConnectionStatus::ConnectionFailed,
        }
    }

    async fn connect_once(&self) -> Result<(), String> {
        let settings = self.settings.read().await;
        if !settings.enabled {
            return Ok(());
        }
        drop(settings);

        let mut client = self.client.lock().await;
        if client.as_ref().map(|c| c.is_connected()).unwrap_or(false) {
            return Ok(());
        }
        if client.is_none() {
            *client = Some(client::DiscordClient::new());
        }
        let client = client.as_mut().ok_or("no client")?;
        client.connect(DISCORD_CLIENT_ID).await
    }
}

/// Background task: repeatedly attempts to connect to Discord until successful,
/// then polls every 5s to detect Discord closing/restarting.
pub async fn auto_connect_task(handle: tauri::AppHandle) {
    let manager = handle.state::<DiscordManager>();
    loop {
        manager.try_connect().await;
        let connected = *manager.status.read().await == DiscordConnectionStatus::Connected;
        if connected {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    }
}

/// Get detailed Discord connection status.
pub async fn discord_status(manager: &DiscordManager) -> DiscordConnectionStatus {
    manager.status.read().await.clone()
}

mod client;
pub mod commands;
