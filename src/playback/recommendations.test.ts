import { describe, it, expect, vi, beforeEach } from "vitest";
import { recommendTracks, trackToSeed } from "@/playback/recommendations";
import type { CatalogTrack, ProviderId, PlaybackKind } from "@/types/catalog";
import type { PlayerTrack } from "@/playback/types";
import { catalogApi } from "@/services/catalogApi";

// Mock perfApi used by the recommendation engine.
vi.mock("@/services/perfApi", () => ({
  artworkLogWrite: vi.fn(),
  perfLogEvent: vi.fn(),
}));

// Mock the Tauri-backed catalog API so the real recommendTracks runs.
vi.mock("@/services/catalogApi", () => ({
  catalogApi: {
    watchNext: vi.fn(),
    artist: vi.fn(),
    album: vi.fn(),
  },
}));

function makeCatalogTrack(
  overrides: Partial<CatalogTrack> = {},
): CatalogTrack {
  return {
    key: "youtubemusic:video1",
    provider: "youtubemusic" as ProviderId,
    providerId: "video1",
    title: "Test Song",
    artistName: "Test Artist",
    artistRef: null,
    albumTitle: null,
    albumRef: null,
    durationMs: 200000,
    artworkUrl: null,
    releaseDate: null,
    explicit: false,
    externalUrl: null,
    license: null,
    licenseUrl: null,
    isrc: null,
    musicbrainzId: null,
    playback: { kind: "full" as PlaybackKind, reason: null },
    ...overrides,
  };
}

function makePlayerTrack(
  overrides: Partial<PlayerTrack> = {},
): PlayerTrack {
  return {
    id: "youtubemusic:video1",
    title: "Test Song",
    artistName: "Test Artist",
    albumTitle: null,
    artworkSrc: null,
    durationMs: 200000,
    source: {
      kind: "catalog",
      provider: "youtubemusic",
      providerId: "video1",
      playback: "full",
    },
    artistRoute: null,
    albumRoute: null,
    ...overrides,
  };
}

describe("trackToSeed / recommendTracks seed exclusion", () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it("excludes the currently playing seed track from recommendations", async () => {
    // watchNext returns the seed track itself plus an unrelated track.
    vi.mocked(catalogApi.watchNext).mockResolvedValue([
      makeCatalogTrack({ key: "youtubemusic:video1", providerId: "video1", title: "Seed Song" }),
      makeCatalogTrack({ key: "youtubemusic:other1", providerId: "other1", title: "Other Song" }),
    ]);

    const seed = trackToSeed(makePlayerTrack());
    const exclude = new Set<string>();

    const results = await recommendTracks(seed, { exclude, limit: 10 });

    // The seed track must not appear, even though watchNext returned it.
    for (const t of results) {
      expect(t.providerId).not.toBe("video1");
    }
    expect(results.some((t) => t.title === "Other Song")).toBe(true);
    expect(results.length).toBe(1);
  });
});