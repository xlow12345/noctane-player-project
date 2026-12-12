import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { libraryApi } from "@/services/libraryApi";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { usePlayerStore } from "@/store/playerStore";
import { useSelectionStore } from "@/store/selectionStore";
import type { Playlist, Track } from "@/types/music";
import { LibraryView } from "./LibraryView";
import { LikedView } from "./LikedView";
import { PlaylistView } from "./PlaylistView";

vi.mock("@/services/perfApi", () => ({ artworkLogWrite: vi.fn(), perfLogEvent: vi.fn() }));

const track: Track = {
  id: 1, title: "Second Song", artistId: null, artistName: "River", albumId: null, albumTitle: "Water",
  trackNumber: 1, discNumber: 1, durationMs: 132_000, year: null, genre: null, source: "local",
  sourceRef: "/music/second.mp3", filePath: "/music/second.mp3", artworkPath: null, addedAt: 0, liked: true,
};
const firstTrack = { ...track, id: 2, title: "First Song", filePath: "/music/first.mp3" };
const playlist: Playlist = {
  id: 1, name: "Evening rotation", trackCount: 3, durationMs: 396_000, artworkPath: null, createdAt: 0, updatedAt: 0,
};

const originalScrollTo = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollTo");
beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, "scrollTo", { configurable: true, value: () => {} });
});
afterAll(() => {
  if (originalScrollTo) Object.defineProperty(HTMLElement.prototype, "scrollTo", originalScrollTo);
  else Reflect.deleteProperty(HTMLElement.prototype, "scrollTo");
});

beforeEach(() => {
  useNavigationStore.setState(useNavigationStore.getInitialState());
  useLibraryStore.setState({ ...useLibraryStore.getInitialState(), status: "ready", playlists: [playlist], likedTracks: [track, firstTrack] });
  usePlayerStore.setState(usePlayerStore.getInitialState());
  useSelectionStore.setState(useSelectionStore.getInitialState());
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
});

afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

describe("Phase 4 collections", () => {
  it("opens the real playlist from the filtered Library collection", () => {
    render(<LibraryView />);
    fireEvent.click(screen.getByRole("button", { name: /Playlists/ }));
    const filter = screen.getByRole("searchbox", { name: "Filter library" });
    fireEvent.change(filter, { target: { value: "missing" } });
    expect(screen.getByRole("heading", { name: "No matching playlists" })).toBeVisible();
    fireEvent.change(filter, { target: { value: "rotation" } });
    fireEvent.click(screen.getByRole("button", { name: /Evening rotation/ }));
    const nav = useNavigationStore.getState();
    expect(nav.history[nav.index]).toEqual({ page: "playlist", id: 1 });
  });

  it("preserves playlist slot order, duplicate tracks, and its shuffled queue dispatch", async () => {
    vi.spyOn(libraryApi, "getPlaylist").mockResolvedValue({ ...playlist, entries: [track, firstTrack, track].map((item, index) => ({
      entryId: index + 10, position: index, track: item,
    })) });
    const playQueue = vi.fn();
    usePlayerStore.setState({ playQueue });
    render(<PlaylistView id={1} />);
    expect(await screen.findByRole("heading", { name: playlist.name })).toBeVisible();
    const rows = within(screen.getByRole("table")).getAllByRole("row").slice(1);
    expect(rows.map((row) => row.querySelector(".music-track-title")?.textContent)).toEqual([track.title, firstTrack.title, track.title]);
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(playQueue.mock.calls[0][0].map((item: Track) => item.title)).toEqual([track.title, firstTrack.title, track.title]);
    fireEvent.click(screen.getByRole("button", { name: "Shuffle" }));
    expect(playQueue.mock.calls[1]).toHaveLength(2);
    expect(playQueue.mock.calls[1][0].map((item: Track) => item.title).sort()).toEqual([firstTrack.title, track.title, track.title]);
  });

  it("keeps persisted likes visible through filtering and uses the visible sort order for Play", () => {
    const playQueue = vi.fn();
    usePlayerStore.setState({ playQueue });
    render(<LikedView />);
    expect(screen.getAllByLabelText("Liked")).toHaveLength(2);
    fireEvent.click(screen.getByRole("button", { name: "Title" }));
    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    expect(playQueue.mock.calls[0][0].map((item: Track) => item.title)).toEqual([firstTrack.title, track.title]);
    fireEvent.change(screen.getByRole("searchbox", { name: "Filter liked songs" }), { target: { value: "First" } });
    expect(screen.queryByRole("button", { name: `Play ${track.title}` })).not.toBeInTheDocument();
    expect(screen.getAllByLabelText("Liked")).toHaveLength(1);
    expect(useLibraryStore.getState().likedTracks).toEqual([track, firstTrack]);
  });
});
