import { CatalogTrackList } from "@/components/catalog/CatalogTrackList";
import { PagedTrackList } from "@/components/catalog/PagedTrackList";
import { CatalogAlbumCard, CatalogArtistCard } from "@/components/catalog/CatalogCards";
import { CardGrid, SectionTitle } from "@/components/ui/Layout";
import { useNavigationStore } from "@/store/navigationStore";
import { OnlineGate } from "./OnlineGate";
import { SearchBody } from "./SearchBody";
import type { CatalogAlbum, CatalogArtist, HomeFeed } from "@/types/catalog";

export function OnlineSongsView() {
  const query = useNavigationStore((s) => s.query).trim();
  if (query) {
    return (
      <SearchBody noun="songs" hasResults={(r) => r.tracks.length > 0}>
        {(r) => <PagedTrackList key={r.query} query={r.query} tracks={r.tracks} cursors={r.trackCursors ?? {}} />}
      </SearchBody>
    );
  }
  return (
    <OnlineGate>
      {(home) => (
        <>
          {home.sections
            .map((section, idx) => {
              const tracks = section.items.flatMap((i) => (i.kind === "track" ? [i.data] : []));
              if (tracks.length === 0) return null;
              return (
                <section key={`${section.title}-${idx}`} className="mb-10">
                  <SectionTitle count={tracks.length}>{section.title}</SectionTitle>
                  <CatalogTrackList tracks={tracks} numbered />
                </section>
              );
            })
            .filter(Boolean)}
        </>
      )}
    </OnlineGate>
  );
}

export function OnlineArtistsView() {
  const query = useNavigationStore((s) => s.query).trim();
  if (query) {
    return (
      <SearchBody noun="artists" hasResults={(r) => r.artists.length > 0}>
        {(r) => (
          <CardGrid>
            {r.artists.map((a) => (
              <CatalogArtistCard key={a.key} artist={a} />
            ))}
          </CardGrid>
        )}
      </SearchBody>
    );
  }
  return (
    <OnlineGate>
      {(home) => (
        <>
          <SectionTitle count={artistItems(home).length}>Popular artists</SectionTitle>
          <CardGrid>
            {artistItems(home).map((a) => (
              <CatalogArtistCard key={a.key} artist={a} />
            ))}
          </CardGrid>
        </>
      )}
    </OnlineGate>
  );
}

export function OnlineAlbumsView() {
  const query = useNavigationStore((s) => s.query).trim();
  if (query) {
    return (
      <SearchBody noun="albums" hasResults={(r) => r.albums.length > 0}>
        {(r) => (
          <CardGrid>
            {r.albums.map((a) => (
              <CatalogAlbumCard key={a.key} album={a} />
            ))}
          </CardGrid>
        )}
      </SearchBody>
    );
  }
  return (
    <OnlineGate>
      {(home) => (
        <>
          <SectionTitle count={albumItems(home).length}>Popular albums</SectionTitle>
          <CardGrid>
            {albumItems(home).map((a) => (
              <CatalogAlbumCard key={a.key} album={a} />
            ))}
          </CardGrid>
        </>
      )}
    </OnlineGate>
  );
}

function artistItems(home: HomeFeed): CatalogArtist[] {
  return home.sections.flatMap((s) => s.items.flatMap((i) => (i.kind === "artist" ? [i.data] : [])));
}

function albumItems(home: HomeFeed): CatalogAlbum[] {
  return home.sections.flatMap((s) => s.items.flatMap((i) => (i.kind === "album" ? [i.data] : [])));
}