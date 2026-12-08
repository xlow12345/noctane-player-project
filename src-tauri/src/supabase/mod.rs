//! Supabase client module for Noctane desktop app.
//!
//! Provides Supabase Auth (signup, signin, signout, session) via the Supabase
//! REST API using `reqwest`. Session tokens (access token, refresh token, expiry)
//! are stored in the operating system's credential store via `KeyringStore`.
//! Public configuration (Supabase URL, anon key) is stored in the
//! `provider_settings` SQLite table. Nothing is stored in the frontend bundle.
//!
//! This module is UI-agnostic: it only exposes Tauri commands and state. The
//! frontend (AuthView, ProfileView, etc.) invokes these commands through Tauri IPC.
//!
//! Errors are mapped to existing `AppError` variants (Network, Provider, Database)
//! — no new error variants are needed.

pub mod client;
pub mod commands;

use crate::catalog::config::ProviderConfig;
use reqwest::Client;

/// Builds the single Supabase auth service shared by all registered commands.
pub fn build_supabase(client: Client, config: ProviderConfig) -> client::SupabaseClient {
    client::SupabaseClient::new(client, config)
}
