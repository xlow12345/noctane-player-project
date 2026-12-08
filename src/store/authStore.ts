import { create } from "zustand";
import { supabaseApi } from "@/services/supabaseApi";
import type {
  SessionStatus,
  SupabaseAuthResult,
  SupabaseStatusResponse,
  isAuthenticatedOnline,
  isStoredSessionOffline,
  isSessionInvalid,
  isRefreshRequired,
  isNoSession,
  isNotConfigured,
} from "@/types/auth";

interface AuthState {
  initialized: boolean;
  loading: boolean;
  session_status: SessionStatus;
  user: {
    userId: string;
    email: string;
    name: string | null;
  } | null;
  error: string | null;

  /** Restore the session from the backend. Safe to call multiple times. */
  initialize: () => Promise<void>;
  signUp: (email: string, password: string, name?: string) => Promise<void>;
  signIn: (email: string, password: string) => Promise<void>;
  signOut: () => Promise<void>;
  clearError: () => void;
}

const initialState = {
  initialized: false,
  loading: false,
  session_status: "not_configured" as SessionStatus,
  user: null,
  error: null,
};

export const useAuthStore = create<AuthState>((set, get) => ({
  ...initialState,

  initialize: async () => {
    const { initialized, loading } = get();
    if (initialized || loading) return;

    set({ loading: true, error: null });
    try {
      const status = await supabaseApi.status();
      set({
        initialized: true,
        loading: false,
        session_status: status.session_status,
        user:
          status.session_status === "authenticated_online" && status.user_id
            ? {
                userId: status.user_id,
                email: status.email ?? "",
                name: status.name,
              }
            : null,
        error: null,
      });
    } catch (err) {
      // Supabase may be unavailable — do not block app startup.
      // Preserve any previously known stored-session state rather than
      // overwriting with "not authenticated" on a transient failure.
      set({
        initialized: true,
        loading: false,
        session_status: "stored_session_offline" as SessionStatus,
        user: null,
        error: err instanceof Error ? err.message : String(err),
      });
    }
  },

  signUp: async (email, password, name) => {
    const { loading } = get();
    if (loading) return;

    set({ loading: true, error: null });
    try {
      const result = await supabaseApi.signUp(email, password);
      set({
        loading: false,
        session_status: result.connected
          ? ("authenticated_online" as SessionStatus)
          : ("no_session" as SessionStatus),
        user: result.connected
          ? { userId: result.user_id, email: result.email, name: result.name ?? name ?? null }
          : null,
        error: null,
      });
    } catch (err) {
      set({ loading: false, error: err instanceof Error ? err.message : String(err) });
    }
  },

  signIn: async (email, password) => {
    const { loading } = get();
    if (loading) return;

    set({ loading: true, error: null });
    try {
      const result = await supabaseApi.signIn(email, password);
      set({
        loading: false,
        session_status: result.connected
          ? ("authenticated_online" as SessionStatus)
          : ("no_session" as SessionStatus),
        user: result.connected
          ? { userId: result.user_id, email: result.email, name: result.name ?? null }
          : null,
        error: null,
      });
    } catch (err) {
      set({ loading: false, error: err instanceof Error ? err.message : String(err) });
    }
  },

  signOut: async () => {
    const { loading } = get();
    if (loading) return;

    set({ loading: true, error: null });
    try {
      await supabaseApi.signOut();
      set({
        loading: false,
        session_status: "no_session" as SessionStatus,
        user: null,
        error: null,
      });
    } catch (err) {
      set({ loading: false, error: err instanceof Error ? err.message : String(err) });
    }
  },

  clearError: () => set({ error: null }),
}));
