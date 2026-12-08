/** Google OAuth 2.0 authentication state for connecting a Google account. */
/**
 * This authenticates the user's Google account and provides access to the
 * YouTube Data API v3 (user's playlists, liked videos, channel info). It does
 * NOT authenticate the YouTube Music InnerTube playback flow used by mpv+yt-dlp,
 * and does NOT fix the "Sign in to confirm you're not a bot" challenge.
 */

export interface GoogleAuthStatus {
  connected: boolean;
  googleId: string | null;
  email: string | null;
  name: string | null;
  picture: string | null;
  expiresAt: number | null;
}

export interface GoogleAuthConnectResponse {
  authUrl: string;
  codeVerifier: string;
}

export interface GoogleAuthCallbackRequest {
  code: string;
  codeVerifier: string;
}

export interface GoogleAuthCallbackResponse {
  connected: boolean;
  googleId: string | null;
  email: string | null;
  name: string | null;
  picture: string | null;
  expiresAt: number | null;
}

/** Supabase Auth session status, matching the Rust `SessionStatus` enum. */
export type SessionStatus =
  | "not_configured"
  | "no_session"
  | "authenticated_online"
  | "stored_session_offline"
  | "session_invalid"
  | "refresh_required";

/** Supabase Auth responses, matching the Rust backend command return types. */
export interface SupabaseAuthResult {
  connected: boolean;
  user_id: string;
  email: string;
  name: string | null;
}

export interface SupabaseStatusResponse {
  session_status: SessionStatus;
  user_id: string | null;
  email: string | null;
  name: string | null;
  expires_at: number | null;
}

/** Whether a session status means the user has an active, validated session. */
export function isAuthenticatedOnline(status: SessionStatus): boolean {
  return status === "authenticated_online";
}

/** Whether a session status means stored credentials exist but could not be validated. */
export function isStoredSessionOffline(status: SessionStatus): boolean {
  return status === "stored_session_offline";
}

/** Whether a session status means Supabase is not configured at all. */
export function isNotConfigured(status: SessionStatus): boolean {
  return status === "not_configured";
}

/** Whether a session status means no stored session exists. */
export function isNoSession(status: SessionStatus): boolean {
  return status === "no_session";
}

/** Whether a session status means the session was revoked/invalidated. */
export function isSessionInvalid(status: SessionStatus): boolean {
  return status === "session_invalid";
}

/** Whether a session status means refresh is needed (may succeed later). */
export function isRefreshRequired(status: SessionStatus): boolean {
  return status === "refresh_required";
}
