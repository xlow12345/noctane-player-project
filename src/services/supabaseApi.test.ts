import { describe, it, expect, vi, beforeEach } from "vitest";

import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const invokeMock = vi.mocked(invoke);

import { supabaseApi } from "@/services/supabaseApi";
import type { SupabaseAuthResult, SupabaseStatusResponse } from "@/types/auth";

describe("supabaseApi contract", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("setConfig invokes supabase_set_config with { url, anon_key }", async () => {
    invokeMock.mockResolvedValue(undefined);

    await supabaseApi.setConfig("https://example.supabase.co", "test-anon-key");

    expect(invokeMock).toHaveBeenCalledWith("supabase_set_config", {
      url: "https://example.supabase.co",
      anon_key: "test-anon-key",
    });
  });

  it("signUp invokes supabase_sign_up with { email, password }", async () => {
    const result: SupabaseAuthResult = {
      connected: true,
      user_id: "user-123",
      email: "user@example.com",
      name: "Test User",
    };
    invokeMock.mockResolvedValue(result);

    const returned = await supabaseApi.signUp("user@example.com", "password123");

    expect(invokeMock).toHaveBeenCalledWith("supabase_sign_up", {
      email: "user@example.com",
      password: "password123",
    });
    expect(returned).toEqual(result);
  });

  it("signIn invokes supabase_sign_in with { email, password }", async () => {
    const result: SupabaseAuthResult = {
      connected: true,
      user_id: "user-123",
      email: "user@example.com",
      name: "Test User",
    };
    invokeMock.mockResolvedValue(result);

    const returned = await supabaseApi.signIn("user@example.com", "password123");

    expect(invokeMock).toHaveBeenCalledWith("supabase_sign_in", {
      email: "user@example.com",
      password: "password123",
    });
    expect(returned).toEqual(result);
  });

  it("signOut invokes supabase_sign_out with no request", async () => {
    invokeMock.mockResolvedValue(undefined);

    await supabaseApi.signOut();

    expect(invokeMock).toHaveBeenCalledWith("supabase_sign_out");
  });

  it("status invokes supabase_status with no request", async () => {
    const result: SupabaseStatusResponse = {
      session_status: "authenticated_online",
      user_id: "user-123",
      email: "user@example.com",
      name: "Test User",
      expires_at: 1700000000,
    };
    invokeMock.mockResolvedValue(result);

    const returned = await supabaseApi.status();

    expect(invokeMock).toHaveBeenCalledWith("supabase_status");
    expect(returned).toEqual(result);
  });

  it("propagates invoke errors", async () => {
    invokeMock.mockRejectedValue(new Error("Backend unavailable"));

    await expect(supabaseApi.status()).rejects.toThrow("Backend unavailable");
  });

  it("propagates sign-up errors", async () => {
    invokeMock.mockRejectedValue(new Error("Email already registered"));

    await expect(
      supabaseApi.signUp("user@example.com", "password123"),
    ).rejects.toThrow("Email already registered");
  });

  it("propagates sign-in errors", async () => {
    invokeMock.mockRejectedValue(new Error("Invalid login credentials"));

    await expect(
      supabaseApi.signIn("user@example.com", "wrongpassword"),
    ).rejects.toThrow("Invalid login credentials");
  });
});
