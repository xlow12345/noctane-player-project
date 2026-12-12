import { StrictMode } from "react";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, act } from "@testing-library/react";
import { Artwork, __testResetCache } from "@/components/ui/Artwork";

import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@/utils/assets", () => ({
  assetUrl: vi.fn((path: string) => `http://asset.localhost${path}`),
}));

const invokeMock = vi.mocked(invoke);

// ---------------------------------------------------------------------------
// Image mock for controlling onload/onerror in tests
// ---------------------------------------------------------------------------

let mockImageInstance: {
  onload: (() => void) | null;
  onerror: (() => void) | null;
  src: string;
} | null = null;

vi.stubGlobal("Image", class {
  onload: (() => void) | null = null;
  onerror: (() => void) | null = null;
  src = "";
  naturalWidth = 100;
  naturalHeight = 100;
  currentSrc = "";
  constructor() {
    mockImageInstance = this;
  }
});

async function simulateImageLoad() {
  await act(async () => {
    mockImageInstance?.onload?.();
    await Promise.resolve();
  });
}

async function simulateImageError() {
  await act(async () => {
    mockImageInstance?.onerror?.();
    await Promise.resolve();
  });
}

function leaseCalls() {
  return invokeMock.mock.calls.filter(([cmd]) =>
    ["artwork_cache_acquire_lease", "artwork_cache_release_lease", "artwork_cache_heartbeat_lease"].includes(
      String(cmd),
    ),
  );
}

function mockLeaseSequence(responses: unknown[]) {
  const queue = [...responses];
  invokeMock.mockImplementation(async (cmd: string) => {
    if (cmd === "artwork_cache_acquire_lease") {
      if (queue.length === 0) throw new Error("unexpected acquireLease call");
      return queue.shift();
    }
    if (cmd === "artwork_cache_release_lease") return { released: true };
    if (cmd === "artwork_cache_heartbeat_lease") return { ok: true };
    if (cmd === "artwork_log_write") return undefined;
    return undefined;
  });
}

describe("Artwork", () => {
  beforeEach(() => {
    __testResetCache();
    invokeMock.mockReset();
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "artwork_cache_release_lease") return { released: true };
      if (cmd === "artwork_cache_heartbeat_lease") return { ok: true };
      if (cmd === "artwork_log_write") return undefined;
      return undefined;
    });
    mockImageInstance = null;
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  // ------------------------------------------------------------------
  // Existing tests (preserved, updated where loadImage is now used)
  // ------------------------------------------------------------------

  it("acquires lease for remote artwork URL", async () => {
    mockLeaseSequence([
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/abc123-100.png", content_hash: "abc123" },
        lease_id: "lease-123",
      },
    ]);

    const { unmount } = render(<Artwork kind="track" src="https://example.com/art.jpg" />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art.jpg", provider: "catalog", source_url: "https://example.com/art.jpg" },
    });
    expect(leaseCalls()).toHaveLength(1);

    unmount();
    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", { request: { lease_id: "lease-123" } });
  });

  it("does not acquire lease for local path", async () => {
    const { unmount } = render(<Artwork kind="track" path="/artwork-cache/blobs/ab/abc123-100.png" />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).not.toHaveBeenCalledWith("artwork_cache_acquire_lease", expect.anything());
    unmount();
  });

  it.each(["asset://localhost/cover.png", "http://asset.localhost/cover.png"])(
    "loads a player asset URL directly: %s",
    async (src) => {
      const { container, unmount } = render(<Artwork kind="track" src={src} />);
      await simulateImageLoad();
      expect(container.querySelector("img")).toHaveAttribute("src", src);
      expect(leaseCalls()).toHaveLength(0);
      unmount();
    },
  );

  it("releases and re-acquires lease on source change", async () => {
    mockLeaseSequence([
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/abc123-100.png", content_hash: "abc123" },
        lease_id: "lease-1",
      },
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/cd/def456-100.png", content_hash: "def456" },
        lease_id: "lease-2",
      },
    ]);

    const { rerender, unmount } = render(<Artwork kind="track" src="https://example.com/art1.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art1.jpg", provider: "catalog", source_url: "https://example.com/art1.jpg" },
    });

    rerender(<Artwork kind="track" src="https://example.com/art2.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", { request: { lease_id: "lease-1" } });
    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art2.jpg", provider: "catalog", source_url: "https://example.com/art2.jpg" },
    });
    unmount();
  });

  it("falls back to remote URL on command failure", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "artwork_cache_acquire_lease") throw new Error("Network error");
      if (cmd === "artwork_log_write") return undefined;
      if (cmd === "artwork_cache_release_lease") return { released: true };
      if (cmd === "artwork_cache_heartbeat_lease") return { ok: true };
      return undefined;
    });

    render(<Artwork kind="track" src="https://example.com/art.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art.jpg", provider: "catalog", source_url: "https://example.com/art.jpg" },
    });
    expect(document.querySelector("div")).toBeTruthy();
  });

  it("does not acquire lease for data URI", async () => {
    const { unmount } = render(<Artwork kind="track" src="data:image/png;base64,abc123" />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).not.toHaveBeenCalledWith("artwork_cache_acquire_lease", expect.anything());
    unmount();
  });

  it("converts cached filesystem path through assetUrl()", async () => {
    mockLeaseSequence([
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/abc123-100.png", content_hash: "abc123" },
        lease_id: "lease-123",
      },
    ]);

    const { unmount } = render(<Artwork kind="track" src="https://example.com/art.jpg" />);

    await act(async () => {
      await Promise.resolve();
    });

    // The lease resolves to a cached local blob; loadImage triggers onload.
    await simulateImageLoad();

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    expect((img as HTMLImageElement).src).toContain("artwork-cache/blobs/ab/abc123-100.png");
    unmount();
  });

  it("does not re-acquire lease when rerendered with same source", async () => {
    mockLeaseSequence([
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/cached-123.png", content_hash: "cached-123" },
        lease_id: "lease-1",
      },
    ]);

    const { rerender, unmount } = render(<Artwork kind="track" src="https://example.com/art.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art.jpg", provider: "catalog", source_url: "https://example.com/art.jpg" },
    });

    rerender(<Artwork kind="track" src="https://example.com/art.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(leaseCalls().filter(([cmd]) => cmd === "artwork_cache_acquire_lease")).toHaveLength(1);
    unmount();
  });

  it("releases lease on unmount and re-acquires on remount", async () => {
    mockLeaseSequence([
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/abc123-100.png", content_hash: "abc123" },
        lease_id: "lease-1",
      },
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/abc123-100.png", content_hash: "abc123" },
        lease_id: "lease-2",
      },
    ]);

    const { unmount } = render(<Artwork kind="track" src="https://example.com/art.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(leaseCalls().filter(([cmd]) => cmd === "artwork_cache_acquire_lease")).toHaveLength(1);
    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art.jpg", provider: "catalog", source_url: "https://example.com/art.jpg" },
    });

    unmount();
    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", { request: { lease_id: "lease-1" } });

    render(<Artwork kind="track" src="https://example.com/art.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(leaseCalls().filter(([cmd]) => cmd === "artwork_cache_acquire_lease")).toHaveLength(2);
    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", { request: { lease_id: "lease-1" } });
  });

  it("cleans up heartbeat and lease on source change without duplicates", async () => {
    mockLeaseSequence([
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/abc123-100.png", content_hash: "abc123" },
        lease_id: "lease-1",
      },
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/cd/def456-100.png", content_hash: "def456" },
        lease_id: "lease-2",
      },
    ]);

    const { rerender, unmount } = render(<Artwork kind="track" src="https://example.com/art1.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art1.jpg", provider: "catalog", source_url: "https://example.com/art1.jpg" },
    });

    rerender(<Artwork kind="track" src="https://example.com/art2.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", { request: { lease_id: "lease-1" } });
    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art2.jpg", provider: "catalog", source_url: "https://example.com/art2.jpg" },
    });

    unmount();
    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", { request: { lease_id: "lease-2" } });
    expect(leaseCalls().filter(([cmd]) => cmd === "artwork_cache_acquire_lease")).toHaveLength(2);
  });

  it("does not crash when lease acquisition fails", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "artwork_cache_acquire_lease") throw new Error("Network error");
      if (cmd === "artwork_log_write") return undefined;
      if (cmd === "artwork_cache_release_lease") return { released: true };
      if (cmd === "artwork_cache_heartbeat_lease") return { ok: true };
      return undefined;
    });

    const { unmount } = render(<Artwork kind="track" src="https://example.com/art.jpg" />);
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: "https://example.com/art.jpg", provider: "catalog", source_url: "https://example.com/art.jpg" },
    });
    expect(document.querySelector("div")).toBeTruthy();
    unmount();
  });

  it("handles React StrictMode setup/cleanup/setup without lease or heartbeat leaks", async () => {
    vi.useFakeTimers();
    const setIntervalSpy = vi.spyOn(globalThis, "setInterval");
    const clearIntervalSpy = vi.spyOn(globalThis, "clearInterval");

    const src = "https://example.com/strictmode-lease.jpg";
    let resolveAcquire1!: (value: unknown) => void;
    let resolveAcquire2!: (value: unknown) => void;
    const acquire1 = new Promise((resolve) => {
      resolveAcquire1 = resolve;
    });
    const acquire2 = new Promise((resolve) => {
      resolveAcquire2 = resolve;
    });
    let acquireCount = 0;

    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "artwork_cache_acquire_lease") {
        acquireCount += 1;
        if (acquireCount === 1) return acquire1;
        if (acquireCount === 2) return acquire2;
        throw new Error("unexpected acquireLease call");
      }
      if (cmd === "artwork_cache_release_lease") return { released: true };
      if (cmd === "artwork_cache_heartbeat_lease") return { ok: true };
      if (cmd === "artwork_log_write") return undefined;
      return undefined;
    });

    try {
      const { container, unmount } = render(
        <StrictMode>
          <Artwork kind="track" src={src} />
        </StrictMode>,
      );

      await act(async () => {
        await Promise.resolve();
      });

      expect(leaseCalls().filter(([cmd]) => cmd === "artwork_cache_acquire_lease")).toHaveLength(2);

      await act(async () => {
        resolveAcquire2({
          artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/active-lease.png", content_hash: "active" },
          lease_id: "lease-2",
        });
        await Promise.resolve();
      });

      await simulateImageLoad();

      const img = container.querySelector("img");
      expect(img).not.toBeNull();
      expect((img as HTMLImageElement).src).toContain("artwork-cache/blobs/ab/active-lease.png");
      expect(setIntervalSpy).toHaveBeenCalledTimes(1);
      expect(leaseCalls().filter(([cmd]) => cmd === "artwork_cache_heartbeat_lease")).toHaveLength(0);

      await act(async () => {
        resolveAcquire1({
          artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/stale-lease.png", content_hash: "stale" },
          lease_id: "lease-1",
        });
        await Promise.resolve();
      });

      expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", {
        request: { lease_id: "lease-1" },
      });
      expect(invokeMock).not.toHaveBeenCalledWith("artwork_cache_release_lease", {
        request: { lease_id: "lease-2" },
      });
      expect(setIntervalSpy).toHaveBeenCalledTimes(1);
      expect((container.querySelector("img") as HTMLImageElement).src).toContain(
        "artwork-cache/blobs/ab/active-lease.png",
      );

      await act(async () => {
        await vi.advanceTimersByTimeAsync(25_000);
      });

      const heartbeats = leaseCalls().filter(([cmd]) => cmd === "artwork_cache_heartbeat_lease");
      expect(heartbeats).toHaveLength(1);
      expect(heartbeats[0]).toEqual([
        "artwork_cache_heartbeat_lease",
        { request: { lease_id: "lease-2" } },
      ]);
      expect(invokeMock).not.toHaveBeenCalledWith("artwork_cache_heartbeat_lease", {
        request: { lease_id: "lease-1" },
      });

      const heartbeatInterval = setIntervalSpy.mock.results[0]?.value;
      unmount();

      expect(invokeMock).toHaveBeenCalledWith("artwork_cache_release_lease", {
        request: { lease_id: "lease-2" },
      });
      expect(clearIntervalSpy).toHaveBeenCalledWith(heartbeatInterval);
      expect(
        leaseCalls().filter(
          ([cmd, payload]) =>
            cmd === "artwork_cache_release_lease" &&
            (payload as { request: { lease_id: string } }).request.lease_id === "lease-1",
        ),
      ).toHaveLength(1);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(25_000);
      });
      expect(leaseCalls().filter(([cmd]) => cmd === "artwork_cache_heartbeat_lease")).toHaveLength(1);
      expect(leaseCalls().filter(([cmd]) => cmd === "artwork_cache_acquire_lease")).toHaveLength(2);
    } finally {
      vi.useRealTimers();
      setIntervalSpy.mockRestore();
      clearIntervalSpy.mockRestore();
    }
  });

  // ------------------------------------------------------------------
  // New focused tests for remote artwork rendering and lease eligibility
  // Using unique URLs per test to avoid LOADED_URLS/FAILED_URLS cross-test pollution
  // ------------------------------------------------------------------

  it("loads and renders remote artwork on successful image load", async () => {
    const src = "https://example.com/ts-load-success.png";
    mockLeaseSequence([
      {
        artwork: { kind: "Remote", url: src, content_hash: null },
        lease_id: null,
      },
    ]);

    const { unmount } = render(<Artwork kind="track" src={src} />);

    await act(async () => {
      await Promise.resolve();
    });

    // Initially loading, no img yet
    expect(document.querySelector("img")).toBeNull();

    // Simulate successful image load
    await simulateImageLoad();

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    expect((img as HTMLImageElement).src).toBe(src);
    unmount();
  });

  it("shows fallback on remote artwork load failure after retries", async () => {
    const src = "https://example.com/ts-load-fail.png";
    mockLeaseSequence([
      {
        artwork: { kind: "Remote", url: src, content_hash: null },
        lease_id: null,
      },
    ]);

    const { unmount } = render(<Artwork kind="track" src={src} />);

    await act(async () => {
      await Promise.resolve();
    });

    // First error -> retry (setTimeout 500ms)
    await simulateImageError();

    // Still loading (retry in progress), no img yet
    expect(document.querySelector("img")).toBeNull();

    // Second error -> failed state, fallback icon
    await simulateImageError();

    expect(document.querySelector("img")).toBeNull();
    expect(document.querySelector("svg")).toBeTruthy();
    unmount();
  });

  it("local library artwork does not acquire lease even when assetUrl returns HTTP-like URL", async () => {
    const uniquePath = "/artwork-cache/blobs/ef/ts-unique-456.png";
    const { unmount } = render(<Artwork kind="track" path={uniquePath} />);

    await act(async () => {
      await Promise.resolve();
    });

    // assetUrl(path) returns "http://asset.localhost/artwork-cache/blobs/ef/ts-unique-456.png"
    // but since it came from `path` (not `src`), no lease is acquired.
    expect(invokeMock).not.toHaveBeenCalledWith("artwork_cache_acquire_lease", expect.anything());

    // The local artwork is loaded directly via loadImage
    await simulateImageLoad();

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    expect((img as HTMLImageElement).src).toContain("ts-unique-456.png");
    unmount();
  });

  it("remote cache miss falls back to remote URL", async () => {
    const src = "https://example.com/ts-cache-miss.png";
    mockLeaseSequence([
      {
        artwork: { kind: "Remote", url: src, content_hash: null },
        lease_id: null,
      },
    ]);

    const { unmount } = render(<Artwork kind="track" src={src} />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: src, provider: "catalog", source_url: src },
    });

    // No cached blob, so remote URL is used directly
    await simulateImageLoad();

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    expect((img as HTMLImageElement).src).toBe(src);
    unmount();
  });

  it("remote unavailable falls back to remote URL without lease", async () => {
    const src = "https://example.com/ts-unavailable.png";
    mockLeaseSequence([
      {
        artwork: { kind: "Unavailable", path: null, url: null, content_hash: null },
        lease_id: null,
      },
    ]);

    const { unmount } = render(<Artwork kind="track" src={src} />);

    await act(async () => {
      await Promise.resolve();
    });

    // Acquire was attempted but returned Unavailable; remote URL still used
    expect(invokeMock).toHaveBeenCalledWith("artwork_cache_acquire_lease", {
      request: { cache_key: src, provider: "catalog", source_url: src },
    });

    await simulateImageLoad();

    const img = document.querySelector("img");
    expect(img).not.toBeNull();
    expect((img as HTMLImageElement).src).toBe(src);
    unmount();
  });

  it("source changes do not allow stale image loads or lease results to overwrite current state", async () => {
    const src1 = "https://example.com/ts-first-stale.png";
    const src2 = "https://example.com/ts-second-stale.png";
    mockLeaseSequence([
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/ab/ts-first.png", content_hash: "ts-first" },
        lease_id: "ts-lease-1",
      },
      {
        artwork: { kind: "Local", path: "/artwork-cache/blobs/cd/ts-second.png", content_hash: "ts-second" },
        lease_id: "ts-lease-2",
      },
    ]);

    const { rerender, unmount } = render(<Artwork kind="track" src={src1} />);
    await act(async () => {
      await Promise.resolve();
    });

    // Resolve first lease -> first artwork cached locally
    await simulateImageLoad();

    expect((document.querySelector("img") as HTMLImageElement).src).toContain("ts-first.png");

    // Change source before second lease resolves
    rerender(<Artwork kind="track" src={src2} />);
    await act(async () => {
      await Promise.resolve();
    });

    // Resolve the second lease
    await simulateImageLoad();

    // Should show the second artwork, not the first
    expect((document.querySelector("img") as HTMLImageElement).src).toContain("ts-second.png");
    expect((document.querySelector("img") as HTMLImageElement).src).not.toContain("ts-first.png");
    unmount();
  });
});
