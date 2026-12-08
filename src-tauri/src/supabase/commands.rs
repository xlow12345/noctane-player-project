//! Tauri commands for Supabase authentication.
//!
//! Commands:
//!   - supabase_set_config: store Supabase URL and anon key
//!   - supabase_sign_up: create a new account
//!   - supabase_sign_in: sign in with email/password
//!   - supabase_sign_out: sign out and clear credentials
//!   - supabase_status: check connection state and refresh tokens if needed

use serde::Deserialize;
use serde::Serialize;
use tauri::State;

use super::client::{SessionStatus, SupabaseClient};
use crate::error::{AppError, AppResult};

/// Request to save Supabase URL and anon key.
#[derive(Debug, Deserialize)]
pub struct SetConfigRequest {
    pub url: String,
    pub anon_key: String,
}

/// Response from `supabase_sign_up` / `supabase_sign_in`.
///
/// `connected` is `true` only when a valid session was actually persisted.
#[derive(Debug, Serialize)]
pub struct AuthResult {
    pub connected: bool,
    pub user_id: String,
    pub email: String,
    pub name: Option<String>,
}

/// Response from `supabase_status`.
#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub session_status: SessionStatus,
    pub user_id: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
    pub expires_at: Option<i64>,
}

/// Save the Supabase URL and anon key to the non-secret configuration table.
#[tauri::command]
pub async fn supabase_set_config(
    auth: State<'_, SupabaseClient>,
    req: SetConfigRequest,
) -> AppResult<()> {
    let trimmed_url = req.url.trim().to_string();
    let trimmed_key = req.anon_key.trim().to_string();
    if trimmed_url.is_empty() || trimmed_key.is_empty() {
        return Err(AppError::Provider(
            "Supabase URL and anon key cannot be empty".to_string(),
        ));
    }
    auth.set_config(trimmed_url, trimmed_key)
}

/// Sign up a new Supabase account with email and password.
///
/// Returns `connected: true` only when a valid session was persisted.
/// Returns `connected: false` when signup succeeded but email confirmation
/// is required (no session tokens issued).
#[tauri::command]
pub async fn supabase_sign_up(
    auth: State<'_, SupabaseClient>,
    email: String,
    password: String,
) -> AppResult<AuthResult> {
    let result = auth.sign_up(email, password).await?;
    Ok(AuthResult {
        connected: result.connected,
        user_id: result.user_id,
        email: result.email,
        name: result.name,
    })
}

/// Sign in to Supabase with email and password.
#[tauri::command]
pub async fn supabase_sign_in(
    auth: State<'_, SupabaseClient>,
    email: String,
    password: String,
) -> AppResult<AuthResult> {
    let result = auth.sign_in(email, password).await?;
    Ok(AuthResult {
        connected: result.connected,
        user_id: result.user_id,
        email: result.email,
        name: result.name,
    })
}

/// Sign out of Supabase and clear all stored credentials.
#[tauri::command]
pub async fn supabase_sign_out(auth: State<'_, SupabaseClient>) -> AppResult<()> {
    auth.sign_out().await
}

/// Check the Supabase connection status.
///
/// Refreshes the access token if it is expired or expiring soon.
/// Network failures preserve stored credentials — they do NOT imply revocation.
#[tauri::command]
pub async fn supabase_status(auth: State<'_, SupabaseClient>) -> AppResult<StatusResponse> {
    let status = auth.status().await?;
    Ok(StatusResponse {
        session_status: status.session_status,
        user_id: status.user_id,
        email: status.email,
        name: status.name,
        expires_at: status.expires_at,
    })
}
