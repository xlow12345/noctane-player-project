import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { AlbumArtistCredits, CatalogAlbumCard } from "@/components/catalog/CatalogCards";
import type { CatalogAlbum } from "@/types/catalog";

// Prevent Tauri/invoke-backed diagnostics (e.g. Artwork debug logging) from failing in jsdom.
vi.mock("@/services/perfApi", () => ({
  artworkLogWrite: vi.fn(),
  perfLogEvent: vi.fn(),
}));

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
    releaseDate: null,
    trackCount: null,
    externalUrl: null,
    license: null,
    playback: "full",
    releaseType: null,
    ...overrides,
  };
}

describe("AlbumArtistCredits", () => {
  it("renders multiple artist segments in source order", () => {
    const album = makeAlbum({
      artistCredits: [
        { text: "THE SCOTTS", artistRef: { provider: "youtubemusic", id: "UC3H5IqPi9y_LvFEQ2-fLAsg" } },
        { text: ", " },
        { text: "Travis Scott", artistRef: { provider: "youtubemusic", id: "UCf_gP4AMRSgAfyzbkeS9k4g" } },
        { text: " & " },
        { text: "Kid Cudi", artistRef: { provider: "youtubemusic", id: "UCo2-dPLJcpbZK84FIt0vD-w" } },
      ],
      artistName: "THE SCOTTS",
      artistRef: { provider: "youtubemusic", id: "UC3H5IqPi9y_LvFEQ2-fLAsg" },
    });
    const { container } = render(<AlbumArtistCredits album={album} />);
    expect(container.textContent).toBe("THE SCOTTS, Travis Scott & Kid Cudi");
  });

  it("links segments with valid refs and leaves separators/no-ref segments non-clickable", () => {
    const album = makeAlbum({
      artistCredits: [
        { text: "Pumpkindoodle", artistRef: { provider: "youtubemusic", id: "UC7T_566p3012vwc4durAVRg" } },
        { text: " & " },
        { text: "Mystery Artist" },
      ],
    });
    const { container } = render(<AlbumArtistCredits album={album} />);
    // EntityLink renders a <button> when a navigable route is present.
    expect(screen.getByRole("button", { name: "Pumpkindoodle" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Mystery Artist" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: " & " })).not.toBeInTheDocument();
    // Separator and non-ref text remain visible in source order.
    expect(container.textContent).toBe("Pumpkindoodle & Mystery Artist");
    expect(screen.getByText("Mystery Artist")).toBeInTheDocument();
  });

  it("does not render duplicate legacy artist name when artistCredits exists", () => {
    const album = makeAlbum({
      artistCredits: [
        { text: "JACKBOYS", artistRef: { provider: "youtubemusic", id: "UCBMfQroopt4mMzegu7-71jw" } },
        { text: " & " },
        { text: "Travis Scott", artistRef: { provider: "youtubemusic", id: "UCf_gP4AMRSgAfyzbkeS9k4g" } },
      ],
      artistName: "JACKBOYS",
      artistRef: { provider: "youtubemusic", id: "UCBMfQroopt4mMzegu7-71jw" },
    });
    const { container } = render(<AlbumArtistCredits album={album} />);
    expect(container.textContent).toBe("JACKBOYS & Travis Scott");
    expect(screen.getAllByRole("button", { name: "JACKBOYS" })).toHaveLength(1);
  });

  it("uses existing single-artist fallback when artistCredits is missing or empty", () => {
    const missing = makeAlbum({
      artistCredits: null,
      artistName: "EsDeeKid",
      artistRef: { provider: "youtubemusic", id: "UCsIzJyBKtXJFokJ4LiY91CQ" },
    });
    const { rerender } = render(<AlbumArtistCredits album={missing} />);
    expect(screen.getByRole("button", { name: "EsDeeKid" })).toBeInTheDocument();
    expect(screen.queryByText(" & ")).not.toBeInTheDocument();

    const empty = makeAlbum({
      artistCredits: [],
      artistName: "Solo Artist",
      artistRef: { provider: "youtubemusic", id: "UCsolo123" },
    });
    rerender(<AlbumArtistCredits album={empty} />);
    expect(screen.getByRole("button", { name: "Solo Artist" })).toBeInTheDocument();

    const unknown = makeAlbum({ artistCredits: undefined, artistName: null, artistRef: null });
    rerender(<AlbumArtistCredits album={unknown} />);
    // Fallback with no artist route renders a plain non-interactive label.
    expect(screen.getByText("Unknown Artist")).toBeInTheDocument();
  });

  it("renders credits correctly in album card and album detail header contexts", () => {
    const album = makeAlbum({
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
    });

    // Album card context.
    const card = render(<CatalogAlbumCard album={album} />);
    expect(card.container.textContent).toContain("HUNCHO JACK, Travis Scott & Quavo");
    // Assert credited segments render in-order with separators visible/non-clickable (card also renders its own title button).
    expect(card.getAllByRole("button", { name: "HUNCHO JACK" }).length).toBeGreaterThanOrEqual(1);
    expect(card.getAllByRole("button", { name: "Travis Scott" }).length).toBeGreaterThanOrEqual(1);
    expect(card.getAllByRole("button", { name: "Quavo" }).length).toBeGreaterThanOrEqual(1);
    expect(card.queryByRole("button", { name: ", " })).not.toBeInTheDocument();
    expect(card.queryByRole("button", { name: " & " })).not.toBeInTheDocument();
    card.unmount();

    // Album detail header context (header passes font-medium styling classes).
    const header = render(<AlbumArtistCredits album={album} className="font-medium text-fg" linkClassName="font-medium text-fg" />);
    expect(header.container.textContent).toBe("HUNCHO JACK, Travis Scott & Quavo");
    expect(header.getAllByRole("button", { name: "HUNCHO JACK" })).toHaveLength(1);
    expect(header.getAllByRole("button", { name: "Travis Scott" }).length).toBeGreaterThanOrEqual(1);
    expect(header.getAllByRole("button", { name: "Quavo" })).toHaveLength(1);
    expect(header.queryByRole("button", { name: ", " })).not.toBeInTheDocument();
  });
});
