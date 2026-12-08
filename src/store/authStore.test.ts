import { describe, it, expect, vi, beforeEach } from "vitest";
import { useAuthStore } from "@/store/authStore";
import { supabaseApi } from "@/services/supabaseApi";
import {
  SupabaseAuthResult,
  SupabaseStatusResponse,
  isAuthenticatedOnline,
  isStoredSessionOffline,
} from "@/types/auth";

vi.mock("@/services/supabaseApi", () => ({
  supabaseApi: {
    setConfig: vi.fn(),
    signUp: vi.fn(),
    signIn: vi.fn(),
    signOut: vi.fn(),
    status: vi.fn(),
  },
}));

const mockedSupabaseApi = vi.mocked(supabaseApi);

function resetStore() {
  useAuthStore.setState({
    initialized: false,
    loading: false,
    session_status: "not_configured",
    user: null,
    error: null,
  });
}

beforeEach(() => {
  vi.resetAllMocks();
  resetStore();
});

describe("authStore initialization", () => {
  it("restores session from supabase_status on initialize", async () => {
    mockedSupabaseApi.status.mockResolvedValue({
      session_status: "authenticated_online",
      user_id: "user-123",
      email: "user@example.com",
      name: "Test User",
      expires_at: 1700000000,
    });

    await useAuthStore.getState().initialize();

    expect(mockedSupabaseApi.status).toHaveBeenCalledTimes(1);
    const { session_status, user, initialized } = useAuthStore.getState();
    expect(session_status).toBe("authenticated_online");
    expect(isAuthenticatedOnline(session_status)).toBe(true);
    expect(initialized).toBe(true);
    expect(user).toEqual({ userId: "user-123", email: "user@example.com", name: "Test User" });
  });

  it("handles Supabase unavailable without crashing", async () => {
    mockedSupabaseApi.status.mockRejectedValue(new Error("Connection refused"));

    await useAuthStore.getState().initialize();

    const { session_status, user, initialized, error } = useAuthStore.getState();
    expect(session_status).toBe("stored_session_offline");
    expect(isStoredSessionOffline(session_status)).toBe(true);
    expect(initialized).toBe(true);
    expect(user).toBeNull();
    expect(error).toBe("Connection refused");
  });

  it("does not re-initialize when already initialized", async () => {
    mockedSupabaseApi.status.mockResolvedValue({
      session_status: "no_session",
      user_id: null,
      email: null,
      name: null,
      expires_at: null,
    });

    await useAuthStore.getState().initialize();
    await useAuthStore.getState().initialize();

    expect(mockedSupabaseApi.status).toHaveBeenCalledTimes(1);
  });

  it("does not start a second initialization while one is in progress", async () => {
    let resolveStatus: (val: SupabaseStatusResponse) => void = () => {};
    const statusPromise = new Promise<SupabaseStatusResponse>((resolve) => {
      resolveStatus = resolve;
    });
    mockedSupabaseApi.status.mockReturnValue(statusPromise);

    const p1 = useAuthStore.getState().initialize();
    const p2 = useAuthStore.getState().initialize();

    resolveStatus({
      session_status: "no_session",
      user_id: null,
      email: null,
      name: null,
      expires_at: null,
    });

    await p1;
    await p2;

    expect(mockedSupabaseApi.status).toHaveBeenCalledTimes(1);
  });

  it("clears error with clearError", async () => {
    mockedSupabaseApi.status.mockRejectedValue(new Error("Boom"));

    await useAuthStore.getState().initialize();
    expect(useAuthStore.getState().error).toBe("Boom");

    useAuthStore.getState().clearError();
    expect(useAuthStore.getState().error).toBeNull();
  });
});

describe("authStore sign-in", () => {
  it("signs in successfully and sets authenticated state", async () => {
    const result: SupabaseAuthResult = {
      connected: true,
      user_id: "user-123",
      email: "user@example.com",
      name: "Test User",
    };
    mockedSupabaseApi.signIn.mockResolvedValue(result);

    await useAuthStore.getState().signIn("user@example.com", "password123");

    expect(mockedSupabaseApi.signIn).toHaveBeenCalledWith("user@example.com", "password123");
    const { session_status, user, error, loading } = useAuthStore.getState();
    expect(isAuthenticatedOnline(session_status)).toBe(true);
    expect(user).toEqual({ userId: "user-123", email: "user@example.com", name: "Test User" });
    expect(error).toBeNull();
    expect(loading).toBe(false);
  });

  it("sign-in failure sets error and unauthenticated state", async () => {
    mockedSupabaseApi.signIn.mockRejectedValue(new Error("Invalid login credentials"));

    await useAuthStore.getState().signIn("user@example.com", "wrong");

    const { session_status, user, error, loading } = useAuthStore.getState();
    expect(isAuthenticatedOnline(session_status)).toBe(false);
    expect(user).toBeNull();
    expect(error).toBe("Invalid login credentials");
    expect(loading).toBe(false);
  });

  it("prevents overlapping sign-in operations", async () => {
    let resolveSignIn: (val: SupabaseAuthResult) => void = () => {};
    const signInPromise = new Promise<SupabaseAuthResult>((resolve) => {
      resolveSignIn = resolve;
    });
    mockedSupabaseApi.signIn.mockReturnValue(signInPromise);

    const p1 = useAuthStore.getState().signIn("a@b.com", "pw");
    const p2 = useAuthStore.getState().signIn("c@d.com", "pw");

    resolveSignIn({
      connected: true,
      user_id: "user-1",
      email: "a@b.com",
      name: null,
    });

    await p1;
    await p2;

    expect(mockedSupabaseApi.signIn).toHaveBeenCalledTimes(1);
  });
});

describe("authStore sign-up", () => {
  it("signs up successfully with active session", async () => {
    const result: SupabaseAuthResult = {
      connected: true,
      user_id: "user-456",
      email: "newuser@example.com",
      name: "New User",
    };
    mockedSupabaseApi.signUp.mockResolvedValue(result);

    await useAuthStore.getState().signUp("newuser@example.com", "password123", "New User");

    expect(mockedSupabaseApi.signUp).toHaveBeenCalledWith("newuser@example.com", "password123");
    const { session_status, user } = useAuthStore.getState();
    expect(isAuthenticatedOnline(session_status)).toBe(true);
    expect(user).toEqual({ userId: "user-456", email: "newuser@example.com", name: "New User" });
  });

  it("sign-up requiring email confirmation shows unauthenticated", async () => {
    const result: SupabaseAuthResult = {
      connected: false,
      user_id: "",
      email: "",
      name: null,
    };
    mockedSupabaseApi.signUp.mockResolvedValue(result);

    await useAuthStore.getState().signUp("newuser@example.com", "password123");

    const { session_status, user } = useAuthStore.getState();
    expect(isAuthenticatedOnline(session_status)).toBe(false);
    expect(user).toBeNull();
  });

  it("sign-up failure sets error", async () => {
    mockedSupabaseApi.signUp.mockRejectedValue(new Error("Email already registered"));

    await useAuthStore.getState().signUp("user@example.com", "password123");

    const { session_status, user, error } = useAuthStore.getState();
    expect(isAuthenticatedOnline(session_status)).toBe(false);
    expect(user).toBeNull();
    expect(error).toBe("Email already registered");
  });
});

describe("authStore sign-out", () => {
  it("signs out successfully and clears user state", async () => {
    // First sign in
    mockedSupabaseApi.signIn.mockResolvedValue({
      connected: true,
      user_id: "user-123",
      email: "user@example.com",
      name: null,
    });
    await useAuthStore.getState().signIn("user@example.com", "password123");
    expect(isAuthenticatedOnline(useAuthStore.getState().session_status)).toBe(true);

    mockedSupabaseApi.signOut.mockResolvedValue(undefined);
    await useAuthStore.getState().signOut();

    expect(mockedSupabaseApi.signOut).toHaveBeenCalledTimes(1);
    const { session_status, user, error } = useAuthStore.getState();
    expect(isAuthenticatedOnline(session_status)).toBe(false);
    expect(user).toBeNull();
    expect(error).toBeNull();
  });

  it("sign-out failure sets error", async () => {
    mockedSupabaseApi.signOut.mockRejectedValue(new Error("Network error"));

    await useAuthStore.getState().signOut();

    const { session_status, user, error, loading } = useAuthStore.getState();
    expect(isAuthenticatedOnline(session_status)).toBe(false);
    expect(user).toBeNull();
    expect(error).toBe("Network error");
    expect(loading).toBe(false);
  });

  it("prevents overlapping sign-out operations", async () => {
    let resolveSignOut: (val: void) => void = () => {};
    const signOutPromise = new Promise<void>((resolve) => {
      resolveSignOut = resolve;
    });
    mockedSupabaseApi.signOut.mockReturnValue(signOutPromise);

    const p1 = useAuthStore.getState().signOut();
    const p2 = useAuthStore.getState().signOut();

    resolveSignOut();

    await p1;
    await p2;

    expect(mockedSupabaseApi.signOut).toHaveBeenCalledTimes(1);
  });
});
