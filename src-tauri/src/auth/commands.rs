//! Tauri commands for Google OAuth 2.0 authentication.
//!
//! Commands:
//!   - auth_google_set_client_id: store the Google OAuth client ID
//!   - auth_google_connect: start the OAuth flow, return authorization URL + PKCE verifier
//!   - auth_google_callback: exchange the authorization code for tokens
//!   - auth_google_status: check connection state and refresh tokens if needed
//!   - auth_google_disconnect: revoke tokens and clear storage

use serde::Deserialize;
use serde::Serialize;
use tauri::State;

use super::google::{AuthStart, CallbackRequest, GoogleAuth, REDIRECT_PORT};
use crate::auth::google::CallbackServer;
use crate::auth::AuthPending;
use crate::error::{AppError, AppResult};

/// Request to save the Google OAuth client ID.
#[derive(Debug, Deserialize)]
pub struct SetClientIdRequest {
    pub client_id: String,
}

/// Response from `auth_google_connect`.
#[derive(Debug, Serialize)]
pub struct ConnectResponse {
    pub auth_url: String,
    pub code_verifier: String,
}

/// Response from `auth_google_status`.
#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub connected: bool,
    pub google_id: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
    pub picture: Option<String>,
    pub expires_at: Option<i64>,
}

/// Save the Google OAuth client ID to the credential store.
///
/// The client ID is persisted in Windows Credential Manager and survives
/// application restarts. Desktop OAuth uses PKCE, so no client secret is
/// required or stored.
#[tauri::command]
pub async fn auth_google_set_client_id(
    auth: State<'_, GoogleAuth>,
    req: SetClientIdRequest,
) -> AppResult<()> {
    let trimmed = req.client_id.trim().to_string();
    if trimmed.is_empty() {
        return Err(AppError::Provider("Client ID cannot be empty".to_string()));
    }
    // Basic validation: Google desktop OAuth client IDs look like
    // "123456789-abcdefghijklmnop.apps.googleusercontent.com".
    if trimmed.len() < 10 || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AppError::Provider(
            "That doesn't look like a valid Google OAuth client ID".to_string(),
        ));
    }
    auth.set_client_id(trimmed)
}

/// Start the Google OAuth flow.
///
/// Generates a PKCE code verifier/challenge pair, starts a localhost callback
/// server to capture the authorization code, and returns the Google
/// authorization URL that the frontend should open in the user's browser.
/// The client ID must have been saved first with `auth_google_set_client_id`
/// or via the `NOCTANE_GOOGLE_CLIENT_ID` environment variable.
#[tauri::command]
pub async fn auth_google_connect(
    auth: State<'_, GoogleAuth>,
    pending: State<'_, AuthPending>,
) -> AppResult<ConnectResponse> {
    let start: AuthStart = auth.start_auth()?;

    // Start the localhost callback server in a background task. When it receives
    // the authorization code from Google's redirect, it stores it in pending state.
    let pending_arc = pending.code.clone();
    tauri::async_runtime::spawn(async move {
        let server = super::google::LocalhostCallbackServer::new(REDIRECT_PORT);
        match server.wait_for_code().await {
            Ok(code) => {
                *pending_arc.lock().await = Some(code);
            }
            Err(e) => {
                eprintln!("OAuth callback server error: {e}");
            }
        }
    });

    Ok(ConnectResponse {
        auth_url: start.auth_url,
        code_verifier: start.code_verifier,
    })
}

/// Complete the OAuth flow by exchanging the authorization code for tokens.
///
/// The frontend calls this after the browser redirects to the localhost callback
/// and the code has been captured by the background server.
#[tauri::command]
pub async fn auth_google_callback(
    auth: State<'_, GoogleAuth>,
    pending: State<'_, AuthPending>,
    req: CallbackRequest,
) -> AppResult<StatusResponse> {
    // Take the code captured by the callback server. If the frontend already
    // has the code (e.g. from a custom protocol handler), use it directly.
    let code = {
        let mut lock = pending.code.lock().await;
        lock.take().unwrap_or_else(|| req.code.clone())
    };

    if code.is_empty() {
        return Err(AppError::Provider(
            "No authorization code received from Google".to_string(),
        ));
    }

    let request = CallbackRequest {
        code,
        code_verifier: req.code_verifier,
    };

    let result = auth.complete_auth(request).await?;

    Ok(StatusResponse {
        connected: true,
        google_id: Some(result.google_id),
        email: Some(result.email),
        name: result.name,
        picture: result.picture,
        expires_at: None, // Will be populated on next status call
    })
}

/// Check the Google account connection status.
///
/// Refreshes the access token if it is expired or expiring soon.
#[tauri::command]
pub async fn auth_google_status(auth: State<'_, GoogleAuth>) -> AppResult<StatusResponse> {
    let status = auth.status().await?;
    Ok(StatusResponse {
        connected: status.connected,
        google_id: status.google_id,
        email: status.email,
        name: status.name,
        picture: status.picture,
        expires_at: status.expires_at,
    })
}

/// Disconnect the Google account: revoke tokens and clear all stored credentials.
#[tauri::command]
pub async fn auth_google_disconnect(auth: State<'_, GoogleAuth>) -> AppResult<()> {
    auth.disconnect().await
}
