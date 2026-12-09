import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, act, cleanup, fireEvent } from "@testing-library/react";

const prefetchYtDlp = vi.fn<(videoId: string, requestId?: string, source?: string) => Promise<void>>(() =>
  Promise.resolve(),
);
vi.mock("@/services/catalogApi", () => ({
  catalogApi: {
    prefetchYtDlp: (videoId: string, requestId?: string, source?: string) =>
      prefetchYtDlp(videoId, requestId, source),
  },
}));
vi.mock("@/services/perfApi", () => ({ perfLogEvent: vi.fn(), artworkLogWrite: vi.fn() }));
vi.mock("@/playback/sources", () => ({ fromCatalog: () => ({}), playSingleTrack: vi.fn() }));
vi.mock("@/store/playerStore", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/store/playerStore")>();
  return {
    ...actual,
    usePlayerStore: (sel: any) => sel({ queue: [], index: -1 }),
    currentTrack: () => null,
  };
});

import { CatalogTrackList } from "@/components/catalog/CatalogTrackList";
import type { CatalogTrack } from "@/types/catalog";

const base = (id: string, provider: "youtubemusic" | "soundcloud"): CatalogTrack => ({
  key: `${provider}:${id}`,
  provider,
  providerId: id,
  title: id,
  albumTitle: "Album",
  artistName: "Artist",
  durationMs: 1000,
  artworkUrl: null,
  explicit: false,
  artistRef: null,
  artistCredits: null,
  albumRef: null,
  playback: { kind: "full", reason: null },
  license: null,
  externalUrl: null,
  releaseDate: null,
  licenseUrl: null,
  isrc: null,
  musicbrainzId: null,
});

describe("CatalogTrackList proactive visible prefetch", () => {
  let originalResizeObserver: typeof ResizeObserver | undefined;
  beforeEach(() => {
    vi.useFakeTimers();
    prefetchYtDlp.mockClear();
    vi.resetModules();
    originalResizeObserver = (globalThis as any).ResizeObserver;
    (globalThis as any).ResizeObserver = class {
      observe() {}
      disconnect() {}
    };
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(168);
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.useRealTimers();
    (globalThis as any).ResizeObserver = originalResizeObserver;
  });

  it("prefetches initial visible YTM tracks without hover (bounded, visible_window)", async () => {
    const { CatalogTrackList: List } = await import("@/components/catalog/CatalogTrackList");
    const tracks = [base("v1", "youtubemusic"), base("v2", "youtubemusic"), base("v3", "youtubemusic"), base("v4", "youtubemusic")];
    render(<List tracks={tracks} />);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
    await act(async () => {
      vi.advanceTimersByTime(120);
    });
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp.mock.calls.map((c) => [c[0], c[2]])).toEqual([
      ["v1", "visible_window"],
    ]);
  });

  it("does not prefetch offscreen or non-YTM tracks", async () => {
    const { CatalogTrackList: List } = await import("@/components/catalog/CatalogTrackList");
    // viewport default 600 -> ~10 rows visible; make first visible include non-YTM and put YTM offscreen
    const tracks: CatalogTrack[] = [];
    for (let i = 0; i < 20; i++) tracks.push(base(`sc${i}`, "soundcloud"));
    tracks.push(base("ytOff", "youtubemusic")); // index 20 -> offscreen with default viewport
    const { container } = render(<List tracks={tracks} />);
    // force small viewport so only first 2 rows visible
    const scroller = container.querySelector('[role="table"]') as HTMLDivElement | null;
    if (scroller) {
      Object.defineProperty(scroller, "clientHeight", { value: 120, configurable: true });
    }
    await act(async () => {
      // trigger resize observer-less path not available; remount with scroll state controlled via prop change is hard.
      // Instead, rely on initial visible window (default viewport 600 means first ~12 visible, all soundcloud) -> none prefetched.
      vi.advanceTimersByTime(120);
    });
    const ids = prefetchYtDlp.mock.calls.map((c) => c[0]);
    expect(ids).not.toContain("ytOff");
    expect(prefetchYtDlp).not.toHaveBeenCalled();
  });

  it("uses the settled viewport instead of overscan and drops undispatched work on unmount", async () => {
    const { CatalogTrackList: List } = await import("@/components/catalog/CatalogTrackList");
    const tracks = Array.from({ length: 20 }, (_, i) => base(`v${i}`, "youtubemusic"));
    const { getByRole, unmount } = render(<List tracks={tracks} />);
    const list = getByRole("table");
    list.scrollTop = 5 * 56 + 40;
    fireEvent.scroll(list);
    list.scrollTop = 9 * 56 + 40;
    fireEvent.scroll(list);
    await act(async () => { vi.advanceTimersByTime(120); });
    expect(prefetchYtDlp.mock.calls.map(([id]) => id)).toEqual(["v9"]);

    list.scrollTop = 13 * 56 + 40;
    fireEvent.scroll(list);
    unmount();
    await act(async () => { vi.advanceTimersByTime(120); });
    expect(prefetchYtDlp.mock.calls.map(([id]) => id)).toEqual(["v9"]);
  });
});
