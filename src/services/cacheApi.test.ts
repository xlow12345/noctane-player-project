import { describe, it, expect, vi, beforeEach } from "vitest";

import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const invokeMock = vi.mocked(invoke);

import { artworkCacheApi } from "@/services/cacheApi";

describe("artworkCacheApi contract", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("getStatus invokes artwork_cache_get_status with no request", async () => {
    invokeMock.mockResolvedValue({
      usageBytes: 0,
      readyBlobCount: 0,
      readyEntryCount: 0,
      limitBytes: null,
      unlimited: false,
      defaultLimitBytes: 2_147_483_648,
    });

    await artworkCacheApi.getStatus();

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_get_status");
  });

  it("setLimit invokes artwork_cache_set_limit with { bytes, unlimited: false }", async () => {
    invokeMock.mockResolvedValue({
      usageBytes: 0,
      readyBlobCount: 0,
      readyEntryCount: 0,
      limitBytes: 5_368_709_120,
      unlimited: false,
      defaultLimitBytes: 2_147_483_648,
    });

    await artworkCacheApi.setLimit(5_368_709_120);

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_set_limit", {
      request: { bytes: 5_368_709_120, unlimited: false },
    });
  });

  it("setUnlimited invokes artwork_cache_set_limit with { unlimited: true }", async () => {
    invokeMock.mockResolvedValue({
      usageBytes: 0,
      readyBlobCount: 0,
      readyEntryCount: 0,
      limitBytes: null,
      unlimited: true,
      defaultLimitBytes: 2_147_483_648,
    });

    await artworkCacheApi.setUnlimited();

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_set_limit", {
      request: { unlimited: true },
    });
  });

  it("enforceLimit invokes artwork_cache_enforce_limit with no request", async () => {
    invokeMock.mockResolvedValue({
      entriesEvicted: 0,
      bytesFreed: 0,
      usageBytesBefore: 0,
      usageBytesAfter: 0,
      unlimited: false,
      limitBytes: 5_368_709_120,
    });

    await artworkCacheApi.enforceLimit();

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_enforce_limit");
  });

  it("acquireLease invokes artwork_cache_acquire_lease with cache_key/provider/source_url", async () => {
    invokeMock.mockResolvedValue({
      artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/hash-100.png", content_hash: "hash" },
      lease_id: "lease-123",
    });

    await artworkCacheApi.acquireLease("artwork:youtubemusic:track:1", "youtubemusic", "https://example.com/art.jpg");

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: {
        cache_key: "artwork:youtubemusic:track:1",
        provider: "youtubemusic",
        source_url: "https://example.com/art.jpg",
      },
    });
  });

  it("acquireLease passes null source_url when sourceUrl is null", async () => {
    invokeMock.mockResolvedValue({
      artwork: { kind: "Remote", url: "https://example.com/art.jpg", content_hash: null },
      lease_id: null,
    });

    await artworkCacheApi.acquireLease("artwork:youtubemusic:track:1", "youtubemusic", null);

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: {
        cache_key: "artwork:youtubemusic:track:1",
        provider: "youtubemusic",
        source_url: null,
      },
    });
  });

  it("releaseLease invokes artwork_cache_release_lease with lease_id", async () => {
    invokeMock.mockResolvedValue({ released: true });

    await artworkCacheApi.releaseLease("lease-123");

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", {
      request: { lease_id: "lease-123" },
    });
  });

  it("heartbeatLease invokes artwork_cache_heartbeat_lease with lease_id", async () => {
    invokeMock.mockResolvedValue({ ok: true });

    await artworkCacheApi.heartbeatLease("lease-123");

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_heartbeat_lease", {
      request: { lease_id: "lease-123" },
    });
  });

  it("propagates invoke errors", async () => {
    invokeMock.mockRejectedValue(new Error("Backend unavailable"));

    await expect(artworkCacheApi.getStatus()).rejects.toThrow("Backend unavailable");
  });

  it("propagates lease acquire errors", async () => {
    invokeMock.mockRejectedValue(new Error("Network error"));

    await expect(
      artworkCacheApi.acquireLease("artwork:youtubemusic:track:1", "youtubemusic", "https://example.com/art.jpg"),
    ).rejects.toThrow("Network error");
  });

  it("propagates lease release errors", async () => {
    invokeMock.mockRejectedValue(new Error("Invalid lease ID"));

    await expect(artworkCacheApi.releaseLease("invalid-uuid")).rejects.toThrow("Invalid lease ID");
  });
});
