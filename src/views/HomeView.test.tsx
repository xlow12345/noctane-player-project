import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useCatalogStore } from "@/store/catalogStore";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { usePlayerStore } from "@/store/playerStore";
import { useScopeStore } from "@/store/scopeStore";
import { fromCatalog } from "@/playback/sources";
import type { CatalogAlbum, CatalogTrack } from "@/types/catalog";
import { HomeView } from "./HomeView";

vi.mock("@/services/perfApi", () => ({ perfLogEvent: vi.fn(), artworkLogWrite: vi.fn() }));

const track: CatalogTrack = {
  key: "youtubemusic:song",
  provider: "youtubemusic",
  providerId: "song",
  title: "Test Record",
  artistName: "Catalog Artist",
  artistRef: { provider: "youtubemusic", id: "artist" },
  albumTitle: null,
  albumRef: null,
  durationMs: 120000,
  artworkUrl: null,
  releaseDate: null,
  explicit: false,
  externalUrl: null,
  license: null,
  licenseUrl: null,
  isrc: null,
  musicbrainzId: null,
  playback: { kind: "full", reason: null },
};

const album: CatalogAlbum = {
  key: "youtubemusic:album",
  provider: "youtubemusic",
  providerId: "album",
  title: "Test Album",
  artistName: "Another Artist",
  artistRef: null,
  artworkUrl: null,
  releaseDate: null,
  trackCount: null,
  externalUrl: null,
  license: null,
  playback: "full",
};

const feed = {
  providers: [],
  sections: [
    { title: "Recommended", items: [{ kind: "track" as const, data: track }] },
    { title: "Recommended", items: [{ kind: "album" as const, data: album }] },
  ],
};

const loadHome = vi.fn(async () => {});
const playQueue = vi.fn();
const ensureQueueHasTracks = vi.fn(async () => {});
const toggle = vi.fn();

beforeEach(() => {
  vi.clearAllMocks();
  useCatalogStore.setState({ home: null, status: "loading", error: null, stale: false, loadHome });
  usePlayerStore.setState({ queue: [], index: -1, status: "idle", playQueue, ensureQueueHasTracks, toggle });
  useLibraryStore.setState({ albums: [], tracks: [], artists: [] });
  useNavigationStore.setState({ history: [{ page: "home" }], index: 0, query: "" });
  useScopeStore.getState().setScope("local");
});
afterEach(cleanup);

describe("Home", () => {
  it("shows catalog loading immediately without reserving space for an empty resume area", () => {
    render(<HomeView />);
    expect(screen.getByRole("heading", { level: 1 })).toBeVisible();
    expect(screen.getByRole("region", { name: "Loading music catalog" })).toHaveAttribute("aria-busy", "true");
    expect(screen.queryByRole("region", { name: "Continue listening" })).not.toBeInTheDocument();
    expect(loadHome).not.toHaveBeenCalled();
  });

  it("labels the real shelf types and uses the existing playback and navigation actions", () => {
    useCatalogStore.setState({ home: feed, status: "ready" });
    render(<HomeView />);
    expect(screen.getByRole("heading", { name: "Recommended songs" })).toBeVisible();
    expect(screen.getByRole("heading", { name: "Recommended albums" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Play Test Record" }));
    expect(playQueue).toHaveBeenCalledWith([fromCatalog(track)], 0);
    expect(ensureQueueHasTracks).toHaveBeenCalledOnce();
    fireEvent.click(screen.getByRole("button", { name: "Catalog Artist" }));
    expect(useNavigationStore.getState().history.at(-1)).toMatchObject({ page: "catalogArtist", id: "artist" });
    expect(playQueue).toHaveBeenCalledOnce();
    fireEvent.click(screen.getByRole("button", { name: "Browse albums" }));
    expect(useScopeStore.getState().scope).toBe("online");
    expect(useNavigationStore.getState().history.at(-1)).toEqual({ page: "albums" });
  });

  it("keeps local artists available offline and forces a retry only on request", () => {
    useCatalogStore.setState({ status: "error", error: "Offline" });
    useLibraryStore.setState({ artists: [{ id: 1, name: "Local Artist", imagePath: null, albumCount: 1, trackCount: 1 }] });
    render(<HomeView />);
    expect(screen.getByRole("status")).toHaveTextContent("could not be reached");
    expect(screen.getByRole("button", { name: "Local Artist" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(loadHome).toHaveBeenCalledExactlyOnceWith(true);
  });

  it("retains saved results and presents the current-track action only when a track exists", () => {
    useCatalogStore.setState({ home: feed, status: "ready", stale: true });
    render(<HomeView />);
    expect(screen.getByRole("status")).toHaveTextContent("Showing saved catalog results");
    expect(screen.getByRole("button", { name: "Play Test Record" })).toBeVisible();
    act(() => usePlayerStore.setState({ queue: [fromCatalog(track)!], index: 0, status: "paused" }));
    const resume = screen.getByRole("region", { name: "Continue listening" });
    fireEvent.click(within(resume).getByRole("button", { name: "Play Test Record" }));
    expect(toggle).toHaveBeenCalledOnce();
  });
});
