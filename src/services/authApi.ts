import { invoke } from "@tauri-apps/api/core";
import type {
  GoogleAuthCallbackRequest,
  GoogleAuthCallbackResponse,
  GoogleAuthConnectResponse,
  GoogleAuthStatus,
} from "@/types/auth";

/** Google OAuth 2.0 authentication commands. */
export const authApi = {
  /** Save the Google OAuth client ID to the credential store. */
  setClientId: (clientId: string) =>
    invoke<void>("auth_google_set_client_id", { client_id: clientId }),

  /** Start the OAuth flow: returns the Google authorization URL and PKCE code verifier.
   *  The client ID must have been saved first via setClientId or NOCTANE_GOOGLE_CLIENT_ID env var. */
  connect: () => invoke<GoogleAuthConnectResponse>("auth_google_connect"),

  /** Complete the OAuth flow: exchange the authorization code for tokens. */
  callback: (code: string, codeVerifier: string) =>
    invoke<GoogleAuthCallbackResponse>("auth_google_callback", { code, code_verifier: codeVerifier }),

  /** Check connection status, refreshing the access token if needed. */
  status: () => invoke<GoogleAuthStatus>("auth_google_status"),

  /** Disconnect: revoke tokens and clear all stored credentials. */
  disconnect: () => invoke<void>("auth_google_disconnect"),
};
