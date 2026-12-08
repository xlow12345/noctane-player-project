import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { fireEvent, render } from "@testing-library/react";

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
  return { ...actual, usePlayerStore: (sel: any) => sel({ queue: [], index: -1 }), currentTrack: () => null };
});

import { CatalogTrackRow } from "@/components/catalog/CatalogTrackRow";
import type { CatalogTrack } from "@/types/catalog";

const baseTrack: Omit<CatalogTrack, "provider" | "providerId" | "key"> = {
  title: "Track",
  albumTitle: "Album",
  artistName: "Artist",
  durationMs: 123000,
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
};

describe("CatalogTrackRow hover prefetch", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    prefetchYtDlp.mockClear();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("does not prefetch on mount", () => {
    const track: CatalogTrack = { ...baseTrack, key: "yt:vid1", provider: "youtubemusic", providerId: "vid1" };
    const { container } = render(<CatalogTrackRow track={track} columns={{ artist: true, album: true }} />);
    expect(container.querySelector('[role="row"]')).toBeTruthy();
    vi.advanceTimersByTime(1000);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
  });

  it("pointer hover on YTM row schedules hover (no immediate backend call) and admits after 500ms", () => {
    const track: CatalogTrack = { ...baseTrack, key: "yt:vidh", provider: "youtubemusic", providerId: "vidh" };
    const { container } = render(<CatalogTrackRow track={track} columns={{ artist: true, album: true }} />);
    const row = container.querySelector('[role="row"]')!;
    fireEvent.pointerEnter(row);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
    vi.advanceTimersByTime(500);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("vidh", expect.any(String), "hover");
  });

  it("never schedules YTM prefetch for non-YTM rows", () => {
    const track: CatalogTrack = { ...baseTrack, key: "sc:1", provider: "soundcloud", providerId: "1" };
    const { container } = render(<CatalogTrackRow track={track} columns={{ artist: true, album: true }} />);
    const row = container.querySelector('[role="row"]')!;
    fireEvent.pointerEnter(row);
    vi.advanceTimersByTime(1000);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
  });
});
