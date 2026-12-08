//! Tauri commands for Discord Rich Presence.

use tauri::State;

use crate::db::Db;
use crate::discord::{
    client::DiscordClient, DiscordConnectionStatus, DiscordManager, DiscordSettings,
    DISCORD_CLIENT_ID,
};
use crate::error::{AppError, AppResult};

/// Get the current Discord Rich Presence settings (customization only, no client ID).
#[tauri::command]
pub fn discord_get_settings(db: State<'_, Db>) -> AppResult<DiscordSettings> {
    let value: Option<String> = db.with(|c| {
        let mut stmt = c.prepare("SELECT value FROM provider_settings WHERE key = ?1")?;
        let mut rows = stmt.query(["discord.settings"])?;
        Ok(rows
            .next()?
            .and_then(|r| r.get::<_, Option<String>>(0).ok())
            .flatten())
    })?;

    Ok(serde_json::from_str(&value.unwrap_or_default()).unwrap_or_default())
}

/// Save Discord Rich Presence settings (customization only).
/// Auto-connects to Discord when enabled.
#[tauri::command]
pub async fn discord_set_settings(
    manager: State<'_, DiscordManager>,
    db: State<'_, Db>,
    settings: DiscordSettings,
) -> AppResult<()> {
    db.with(|c| {
        c.execute(
            "INSERT INTO provider_settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![
                "discord.settings",
                serde_json::to_string(&settings).map_err(|e| AppError::Provider(e.to_string()))?
            ],
        )
        .map_err(|e| AppError::Provider(format!("Discord settings save: {e}")))?;
        Ok(())
    })?;

    {
        let mut s = manager.settings.write().await;
        *s = settings.clone();
    }

    if settings.enabled {
        let mut client = manager.client.lock().await;
        if client.is_none() {
            *client = Some(DiscordClient::new());
        }
        if let Some(c) = client.as_mut() {
            if !c.is_connected() {
                let result = c.connect(DISCORD_CLIENT_ID).await;
                if result.is_err() {
                    let err = result.err().unwrap();
                    let status = if err.contains("not running") {
                        DiscordConnectionStatus::DiscordNotRunning
                    } else {
                        DiscordConnectionStatus::ConnectionFailed
                    };
                    let mut s = manager.status.write().await;
                    *s = status.clone();
                    eprintln!("[noctane:discord] Settings save — connect attempt: {status:?}");
                } else {
                    let mut s = manager.status.write().await;
                    *s = DiscordConnectionStatus::Connected;
                }
            }
        }
    } else {
        let mut client = manager.client.lock().await;
        if let Some(c) = client.as_mut() {
            let _ = c.clear().await;
        }
        *client = None;
        let mut s = manager.status.write().await;
        *s = DiscordConnectionStatus::Disconnected;
    }

    Ok(())
}

/// Update Discord Rich Presence with current track info.
/// Auto-connects to Discord if enabled and not yet connected.
/// Reconnects if SET_ACTIVITY fails due to lost connection.
#[tauri::command]
pub async fn discord_update_presence(
    manager: State<'_, DiscordManager>,
    activity: Option<serde_json::Value>,
) -> AppResult<()> {
    let settings = manager.settings.read().await.clone();
    if !settings.enabled {
        return Ok(());
    }

    let mut client = manager.client.lock().await;
    if client.is_none() {
        *client = Some(DiscordClient::new());
    }
    if let Some(c) = client.as_mut() {
        if !c.is_connected() {
            let result = c.connect(DISCORD_CLIENT_ID).await;
            if result.is_err() {
                let err = result.err().unwrap();
                let status = if err.contains("not running") {
                    DiscordConnectionStatus::DiscordNotRunning
                } else {
                    DiscordConnectionStatus::ConnectionFailed
                };
                let mut s = manager.status.write().await;
                *s = status.clone();
                eprintln!("[noctane:discord] update_presence — connect attempt: {status:?}");
                return Ok(());
            }
            let mut s = manager.status.write().await;
            *s = DiscordConnectionStatus::Connected;
        }
        if let Some(activity) = activity {
            let result = c.update_activity(&activity).await;
            if result.is_err() {
                let err = result.err().unwrap();
                if err.contains("Not connected") {
                    eprintln!("[noctane:discord] SET_ACTIVITY failed — connection lost, will reconnect on next tick");
                    let mut s = manager.status.write().await;
                    *s = DiscordConnectionStatus::Disconnected;
                }
            }
        }
    }
    Ok(())
}

/// Clear Discord Rich Presence (disconnect).
#[tauri::command]
pub async fn discord_clear_presence(manager: State<'_, DiscordManager>) -> AppResult<()> {
    let mut client = manager.client.lock().await;
    if let Some(c) = client.as_mut() {
        let _ = c.clear().await;
    }
    *client = None;
    let mut s = manager.status.write().await;
    *s = DiscordConnectionStatus::Disconnected;
    Ok(())
}

/// Check if Discord is connected.
#[tauri::command]
pub async fn discord_is_connected(manager: State<'_, DiscordManager>) -> AppResult<bool> {
    let client = manager.client.lock().await;
    Ok(client.as_ref().map(|c| c.is_connected()).unwrap_or(false))
}

/// Get the detailed Discord connection status.
/// Attempts to connect if enabled and not yet connected.
#[tauri::command]
pub async fn discord_status(
    manager: State<'_, DiscordManager>,
) -> AppResult<DiscordConnectionStatus> {
    // Refresh connection state by attempting a connect if enabled and not connected.
    let settings = manager.settings.read().await;
    let enabled = settings.enabled;
    drop(settings);

    if enabled {
        let mut client = manager.client.lock().await;
        if client.is_none() {
            *client = Some(DiscordClient::new());
        }
        if let Some(c) = client.as_mut() {
            if !c.is_connected() {
                let result = c.connect(DISCORD_CLIENT_ID).await;
                if result.is_err() {
                    let err = result.err().unwrap();
                    let status = if err.contains("not running") {
                        DiscordConnectionStatus::DiscordNotRunning
                    } else {
                        DiscordConnectionStatus::ConnectionFailed
                    };
                    let mut s = manager.status.write().await;
                    *s = status.clone();
                    return Ok(status);
                }
            }
        }
        let mut s = manager.status.write().await;
        *s = DiscordConnectionStatus::Connected;
        Ok(DiscordConnectionStatus::Connected)
    } else {
        Ok(DiscordConnectionStatus::Disconnected)
    }
}
