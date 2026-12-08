//! Google OAuth 2.0 authentication module.
//!
//! Provides desktop-app OAuth 2.0 with PKCE for connecting a Google account.
//! Tokens are stored in the OS credential store (Windows Credential Manager).

pub mod commands;
pub mod google;

use std::sync::Arc;

use crate::auth::google::GoogleAuth;
use crate::catalog::config::ProviderConfig;
use reqwest::Client;

/// Shared state for the pending OAuth callback code, set by the callback server
/// and consumed by the `auth_google_callback` command.
pub struct AuthPending {
    pub code: Arc<tokio::sync::Mutex<Option<String>>>,
}

impl Default for AuthPending {
    fn default() -> Self {
        Self {
            code: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }
}

/// Builds the `GoogleAuth` service from Tauri-managed state.
pub fn build_auth(client: Client, config: ProviderConfig) -> GoogleAuth {
    GoogleAuth::new(client, config)
}
