//! Discord IPC client for Windows.
//!
//! Connects to Discord's named pipes \\?\pipe\discord-ipc-0 through 9.
//! Protocol: 8-byte header (opcode LE u32 + length LE u32) + JSON payload.

use serde::{Deserialize, Serialize};

#[cfg(windows)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

#[cfg(windows)]
const PIPE_BASE: &str = r"\\?\pipe\discord-ipc-";

#[derive(Debug, Serialize)]
struct Handshake {
    v: u32,
    client_id: String,
}

#[derive(Debug, Deserialize)]
struct HandshakeResponse {
    cmd: String,
    evt: Option<String>,
}

pub struct DiscordClient {
    #[cfg(windows)]
    connection: Option<NamedPipeClient>,
    #[cfg(not(windows))]
    connection: Option<()>,
    client_id: Option<String>,
}

impl DiscordClient {
    pub fn new() -> Self {
        DiscordClient {
            connection: None,
            client_id: None,
        }
    }

    #[cfg(windows)]
    fn frame(opcode: u32, payload: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&opcode.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload.as_bytes());
        out
    }

    #[cfg(windows)]
    async fn read_frame(pipe: &mut NamedPipeClient) -> Result<String, String> {
        let mut header = [0u8; 8];
        pipe.read_exact(&mut header)
            .await
            .map_err(|e| e.to_string())?;
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let mut payload = vec![0u8; len];
        pipe.read_exact(&mut payload)
            .await
            .map_err(|e| e.to_string())?;
        String::from_utf8(payload).map_err(|e| e.to_string())
    }

    #[cfg(windows)]
    pub async fn connect(&mut self, client_id: &str) -> Result<(), String> {
        let mut any_pipe_opened = false;
        for i in 0..10 {
            let pipe_name = format!("{}{}", PIPE_BASE, i);
            eprintln!("[noctane:discord] Trying pipe: discord-ipc-{}", i);
            match ClientOptions::new().open(pipe_name) {
                Ok(mut pipe) => {
                    any_pipe_opened = true;
                    eprintln!("[noctane:discord] Pipe opened: discord-ipc-{}", i);
                    let handshake = Handshake {
                        v: 1,
                        client_id: client_id.to_string(),
                    };
                    let msg = serde_json::to_string(&handshake).map_err(|e| e.to_string())?;
                    let frame = Self::frame(0, &msg);
                    if pipe.write_all(&frame).await.is_err() {
                        eprintln!("[noctane:discord] Failed to write handshake to discord-ipc-{i}");
                        continue;
                    }

                    match Self::read_frame(&mut pipe).await {
                        Ok(text) => {
                            eprintln!(
                                "[noctane:discord] Received response from discord-ipc-{i}: {text}"
                            );
                            if let Ok(response) = serde_json::from_str::<HandshakeResponse>(&text) {
                                if response.cmd == "DISPATCH"
                                    && response.evt.as_deref() == Some("READY")
                                {
                                    self.connection = Some(pipe);
                                    self.client_id = Some(client_id.to_string());
                                    return Ok(());
                                }
                            }
                        }
                        Err(_) => continue,
                    }
                }
                _ => continue,
            }
        }
        if any_pipe_opened {
            eprintln!("[noctane:discord] Pipe(s) opened but handshake failed - Discord may be running but not responding");
            Err("Discord handshake failed".to_string())
        } else {
            Err("Discord not running".to_string())
        }
    }

    #[cfg(not(windows))]
    pub async fn connect(&mut self, _client_id: &str) -> Result<(), String> {
        Err("Discord Rich Presence IPC is only supported on Windows".to_string())
    }

    #[cfg(windows)]
    pub async fn update_activity(&mut self, activity: &serde_json::Value) -> Result<(), String> {
        let Some(ref mut pipe) = self.connection else {
            return Err("Not connected to Discord".to_string());
        };

        let payload = serde_json::json!({
            "v": 1,
            "cmd": "SET_ACTIVITY",
            "nonce": uuid::Uuid::new_v4().to_string(),
            "args": {
                "pid": std::process::id(),
                "activity": activity
            }
        });

        let msg = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        let frame = Self::frame(1, &msg);
        pipe.write_all(&frame)
            .await
            .map_err(|_| "Failed to send activity".to_string())?;
        let _ = Self::read_frame(pipe).await;
        Ok(())
    }

    #[cfg(not(windows))]
    pub async fn update_activity(&mut self, _activity: &serde_json::Value) -> Result<(), String> {
        Ok(())
    }

    #[cfg(windows)]
    pub async fn clear(&mut self) -> Result<(), String> {
        eprintln!("[noctane:discord] Clearing Discord presence");
        if let Some(ref mut pipe) = self.connection {
            let payload = serde_json::json!({
                "v": 1,
                "cmd": "SET_ACTIVITY",
                "nonce": uuid::Uuid::new_v4().to_string(),
                "args": { "pid": std::process::id() }
            });
            let msg = serde_json::to_string(&payload).unwrap_or_default();
            let frame = Self::frame(1, &msg);
            let _ = pipe.write_all(&frame).await;
            let _ = Self::read_frame(pipe).await;
        }

        self.connection = None;
        self.client_id = None;
        Ok(())
    }

    #[cfg(not(windows))]
    pub async fn clear(&mut self) -> Result<(), String> {
        self.connection = None;
        self.client_id = None;
        Ok(())
    }

    pub fn is_connected(&self) -> bool {
        self.connection.is_some()
    }
}
