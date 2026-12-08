import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { CatalogAlbumView } from "@/views/CatalogAlbumView";
import type { AlbumDetail, CatalogAlbum } from "@/types/catalog";

// jsdom lacks ResizeObserver/scrollTo used by child components unrelated to header assertions.
class ResizeObserverMock {
  observe() {}
  unobserve() {}
  disconnect() {}
}
(globalThis as any).ResizeObserver = ResizeObserverMock;

vi.mock("@/services/perfApi", () => ({
  artworkLogWrite: vi.fn(),
  perfLogEvent: vi.fn(),
}));

vi.mock("@/services/catalogApi", () => ({
  catalogApi: {
    album: vi.fn(),
  },
}));

vi.mock("@/hooks/useCatalogQuery", () => ({
  useCatalogQuery: vi.fn(),
}));

// Header-only focus: avoid unrelated track list virtualization/DOM behavior in jsdom.
vi.mock("@/components/catalog/CatalogTrackList", () => ({
  CatalogTrackList: () => null,
}));

import { useCatalogQuery } from "@/hooks/useCatalogQuery";

function makeAlbum(overrides: Partial<CatalogAlbum> = {}): CatalogAlbum {
  return {
    key: "youtubemusic:MPREb_test",
    provider: "youtubemusic",
    providerId: "MPREb_test",
    title: "Test Album",
    artistName: null,
    artistRef: null,
    artistCredits: null,
    artworkUrl: null,
    releaseDate: "2020-01-01",
    trackCount: 1,
    externalUrl: null,
    license: null,
    playback: "full",
    releaseType: null,
    ...overrides,
  };
}

function mockDetail(album: CatalogAlbum) {
  const detail: AlbumDetail = { album, tracks: [] };
  vi.mocked(useCatalogQuery).mockReturnValue({
    data: detail,
    stale: false,
    loading: false,
    error: null,
    reload: vi.fn(),
  } as any);
}

describe("CatalogAlbumView header artist credits", () => {
  it("renders multiple artist credits in source order without Unknown Artist", () => {
    mockDetail(
      makeAlbum({
        title: "Huncho Jack, Jack Huncho",
        artistCredits: [
          { text: "HUNCHO JACK", artistRef: { provider: "youtubemusic", id: "UC5-rAwkPS9mMewpEWCH2Eqw" } },
          { text: ", " },
          { text: "Travis Scott", artistRef: { provider: "youtubemusic", id: "UCf_gP4AMRSgAfyzbkeS9k4g" } },
          { text: " & " },
          { text: "Quavo", artistRef: { provider: "youtubemusic", id: "UC5IkSn-EFsUu3XANYklXc8g" } },
        ],
        artistName: "HUNCHO JACK",
        artistRef: { provider: "youtubemusic", id: "UC5-rAwkPS9mMewpEWCH2Eqw" },
      }),
    );

    render(<CatalogAlbumView provider="youtubemusic" id="MPREb_jCYABR4q0Nq" />);

    expect(screen.getByRole("heading", { name: "Huncho Jack, Jack Huncho" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "HUNCHO JACK" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Travis Scott" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Quavo" })).toBeInTheDocument();
    expect(screen.queryByText("Unknown Artist")).not.toBeInTheDocument();
    // Exact segment order/text (including separators) present.
    const headerArtist = screen.getByRole("button", { name: "HUNCHO JACK" }).parentElement;
    expect(headerArtist?.textContent).toBe("HUNCHO JACK, Travis Scott & Quavo");
  });

  it("uses legacy fallback when credits are absent without duplicate artist name", () => {
    mockDetail(
      makeAlbum({
        artistCredits: null,
        artistName: "EsDeeKid",
        artistRef: { provider: "youtubemusic", id: "UCsIzJyBKtXJFokJ4LiY91CQ" },
      }),
    );

    render(<CatalogAlbumView provider="youtubemusic" id="MPREb_E7SuhMxTWX4" />);

    expect(screen.getByRole("button", { name: "EsDeeKid" })).toBeInTheDocument();
    expect(screen.queryByText("Unknown Artist")).not.toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "EsDeeKid" })).toHaveLength(1);
  });
});
