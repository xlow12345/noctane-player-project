import { Disc3, Music, Users } from "lucide-react";
import { CatalogTrackList } from "@/components/catalog/CatalogTrackList";
import { PagedTrackList } from "@/components/catalog/PagedTrackList";
import { CatalogAlbumCard, CatalogArtistCard } from "@/components/catalog/CatalogCards";
import { EmptyState } from "@/components/ui/EmptyState";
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
    <OnlineGate className="browse-page">
      {(home) => (
        <>
          <h1 className="app-page-heading browse-heading">Songs</h1>
          {!home.sections.some((section) => section.items.some((item) => item.kind === "track")) && (
            <EmptyState icon={Music} title="No songs in this feed" description="Try searching for a song or switching to your local library." />
          )}
          {home.sections
            .map((section, idx) => {
              const tracks = section.items.flatMap((i) => (i.kind === "track" ? [i.data] : []));
              if (tracks.length === 0) return null;
              return (
                <section key={`${section.title}-${idx}`} className="mb-10">
                  <SectionTitle count={tracks.length}>{section.title}</SectionTitle>
                  <CatalogTrackList tracks={tracks} numbered presentation="music" />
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
    <OnlineGate className="browse-page">
      {(home) => {
        const items = artistItems(home);
        return (
          <>
            <h1 className="app-page-heading browse-heading">Artists</h1>
            {items.length === 0 ? (
              <EmptyState icon={Users} title="No artists in this feed" description="Try searching or switching to your local library." />
            ) : (
              <>
                <SectionTitle count={items.length}>Popular artists</SectionTitle>
                <CardGrid>
                  {items.map((item) => (
                    <CatalogArtistCard key={item.key} artist={item} />
                  ))}
                </CardGrid>
              </>
            )}
          </>
        );
      }}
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
    <OnlineGate className="browse-page">
      {(home) => {
        const items = albumItems(home);
        return (
          <>
            <h1 className="app-page-heading browse-heading">Albums</h1>
            {items.length === 0 ? (
              <EmptyState icon={Disc3} title="No albums in this feed" description="Try searching or switching to your local library." />
            ) : (
              <>
                <SectionTitle count={items.length}>Popular albums</SectionTitle>
                <CardGrid>
                  {items.map((item) => (
                    <CatalogAlbumCard key={item.key} album={item} />
                  ))}
                </CardGrid>
              </>
            )}
          </>
        );
      }}
    </OnlineGate>
  );
}

function artistItems(home: HomeFeed): CatalogArtist[] {
  return home.sections.flatMap((s) => s.items.flatMap((i) => (i.kind === "artist" ? [i.data] : [])));
}

function albumItems(home: HomeFeed): CatalogAlbum[] {
  return home.sections.flatMap((s) => s.items.flatMap((i) => (i.kind === "album" ? [i.data] : [])));
}