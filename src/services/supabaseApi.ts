import { invoke } from "@tauri-apps/api/core";
import type { SupabaseAuthResult, SupabaseStatusResponse } from "@/types/auth";

/** Supabase Auth commands, backed by the Rust backend. */
export const supabaseApi = {
  /** Save Supabase URL and anon key to backend configuration. */
  setConfig: (url: string, anonKey: string) =>
    invoke<void>("supabase_set_config", { url, anon_key: anonKey }),

  /** Create a new Supabase account with email and password. */
  signUp: (email: string, password: string) =>
    invoke<SupabaseAuthResult>("supabase_sign_up", { email, password }),

  /** Sign in to Supabase with email and password. */
  signIn: (email: string, password: string) =>
    invoke<SupabaseAuthResult>("supabase_sign_in", { email, password }),

  /** Sign out and clear local credentials. */
  signOut: () => invoke<void>("supabase_sign_out"),

  /** Check Supabase connection status, refreshing the access token if needed. */
  status: () => invoke<SupabaseStatusResponse>("supabase_status"),
};
