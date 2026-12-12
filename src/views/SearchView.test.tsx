import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { useScopeStore } from "@/store/scopeStore";
import type { CatalogArtist, SearchResults } from "@/types/catalog";
import { SearchView } from "./SearchView";
import { useOnlineSearch } from "./online/useOnlineSearch";

vi.mock("./online/useOnlineSearch", () => ({ useOnlineSearch: vi.fn() }));
vi.mock("@/services/libraryApi", () => ({ libraryApi: { searchTracks: vi.fn(async () => []) } }));
vi.mock("@/services/perfApi", () => ({ artworkLogWrite: vi.fn(), perfLogEvent: vi.fn() }));

const artist: CatalogArtist = {
  key: "youtubemusic:artist",
  provider: "youtubemusic",
  providerId: "artist",
  name: "Catalog artist",
  imageUrl: null,
  externalUrl: null,
  followers: null,
  albumCount: null,
  playback: "full",
};

function emptyResults(query: string): SearchResults {
  return { query, artists: [], albums: [], tracks: [], providers: [], trackCursors: {} };
}

const reload = vi.fn();
function searchState(overrides: Partial<ReturnType<typeof useOnlineSearch>>) {
  vi.mocked(useOnlineSearch).mockReturnValue({ query: "rotation", data: null, error: null, stale: false, loading: false, reload, ...overrides });
}

afterEach(cleanup);
beforeEach(() => {
  useNavigationStore.setState({ ...useNavigationStore.getInitialState(), query: "rotation" });
  useLibraryStore.setState(useLibraryStore.getInitialState());
  useScopeStore.setState({ scope: "local" });
  reload.mockClear();
});

describe("Phase 2 Search", () => {
  it("keeps outdated results hidden while allowing the new search to be retried", () => {
    searchState({ query: "previous", data: { ...emptyResults("previous"), artists: [artist] } });
    const view = render(<SearchView />);
    expect(screen.getByRole("searchbox", { name: "Search music" })).toHaveValue("rotation");
    expect(screen.getByRole("status")).toHaveTextContent("Searching");
    expect(screen.queryByText(artist.name)).not.toBeInTheDocument();

    searchState({ error: "Provider timed out" });
    view.rerender(<SearchView />);
    expect(screen.getByRole("heading", { name: "Search failed" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(reload).toHaveBeenCalledOnce();
  });

  it("opens the existing online Artists destination with the current query", () => {
    const artists = Array.from({ length: 4 }, (_, i) => ({ ...artist, key: `${i}`, providerId: `${i}`, name: `Artist ${i}` }));
    searchState({ data: { ...emptyResults("rotation"), artists } });
    render(<SearchView />);
    expect(screen.getAllByRole("button", { name: /^Artist \d$/ })).toHaveLength(3);
    fireEvent.click(screen.getByRole("button", { name: "All artists" }));
    const { history, index, query } = useNavigationStore.getState();
    expect(history[index]).toEqual({ page: "artists" });
    expect(query).toBe("rotation");
    expect(useScopeStore.getState().scope).toBe("online");
  });

  it("finds matching local playlists even when there are no online matches", () => {
    searchState({ data: emptyResults("rotation") });
    useLibraryStore.setState({ playlists: [{
      id: 8, name: "Evening rotation", createdAt: 0, updatedAt: 0, trackCount: 0, durationMs: 0, artworkPath: null,
    }] });
    render(<SearchView />);
    const heading = screen.getByRole("heading", { name: /Playlists in your library/ });
    const section = heading.closest("section")!;
    fireEvent.click(within(section).getByRole("button", { name: "Evening rotation" }));
    const { history, index } = useNavigationStore.getState();
    expect(history[index]).toEqual({ page: "playlist", id: 8 });
  });
});
