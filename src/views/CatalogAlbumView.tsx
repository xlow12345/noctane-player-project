import { Disc3 } from "lucide-react";
import { useEffect } from "react";
import { AvailabilityBadge, ProviderBadge } from "@/components/catalog/badges";
import { AlbumArtistCredits } from "@/components/catalog/CatalogCards";
import { CatalogNotice } from "@/components/catalog/CatalogNotice";
import { CatalogTrackList } from "@/components/catalog/CatalogTrackList";
import { ExternalLink } from "@/components/catalog/ExternalLink";
import { EmptyState } from "@/components/ui/EmptyState";
import { MusicDetailHeader, MusicLoading, MusicSection } from "@/components/ui/MusicPage";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { PageScroll } from "@/components/ui/Layout";
import { useCatalogQuery } from "@/hooks/useCatalogQuery";
import { catalogQueue } from "@/playback/sources";
import { catalogApi } from "@/services/catalogApi";
import { detailCache } from "@/services/detailCache";
import { PROVIDER_NAMES, type AlbumDetail, type ProviderId } from "@/types/catalog";
import { formatTotalDuration, pluralize, releaseYear } from "@/utils/format";
import { PlaybackActions } from "./PlaybackActions";

const isDev = Boolean((import.meta as unknown as { env?: { DEV?: boolean } }).env?.DEV);
const diag = (event: string, details: string) => {
  if (isDev) {
    try { console.log(`[F1.7-diag][${event}] ${details}`); } catch { /* ignore */ }
  }
};

const albumCacheKey = (provider: ProviderId, id: string) => `album:${provider}:${id}`;

export function CatalogAlbumView({ provider, id }: { provider: ProviderId; id: string }) {
  const cacheKey = albumCacheKey(provider, id);
  const cached = detailCache.get<AlbumDetail>(cacheKey);

  useEffect(() => {
    diag("album.view.mount", `provider=${provider} id=${id} cache_hit=${cached != null}`);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [provider, id]);

  const { data, stale, loading, error, reload } = useCatalogQuery(
    () => catalogApi.album(provider, id),
    [provider, id],
    true,
    cached,
  );

  useEffect(() => {
    if (data) {
      diag(
        "album.view.received",
        `provider=${provider} id=${id} stale=${stale} loading=${loading} album_title=${data.album.title} artwork_url_present=${data.album.artworkUrl != null} tracks.len=${data.tracks.length}`,
      );
    }
    if (error && !data) {
      diag("album.view.error", `provider=${provider} id=${id} error=${error}`);
    }
  }, [data, stale, loading, error, provider, id]);

  if (error && !data) return <ErrorNotice title="Can't open this album" message={error} onRetry={reload} />;
  if (!data) return loading ? <PageScroll className="music-page"><MusicLoading label="Loading album…" detail="album" /></PageScroll> : null;

  // Cache fresh results for instant remounts.
  if (data && !stale && !loading) {
    detailCache.set(cacheKey, data);
  }

  const { album, tracks } = data;

  diag(
    "album.view.render",
    `provider=${provider} id=${id} stale=${stale} album_title=${album.title} artwork_url_present=${album.artworkUrl != null} tracks.len=${tracks.length}`,
  );

  const year = releaseYear(album.releaseDate);
  const totalMs = tracks.reduce((sum, t) => sum + t.durationMs, 0);
  const unplayable = tracks.filter((t) => t.playback.kind === "none").length;
  return (
    <PageScroll className="music-page">
      <CatalogNotice stale={stale} onRetry={reload} />
      <MusicDetailHeader
        kind="album"
        src={album.artworkUrl}
        title={album.title}
        metadata={(
          <>
            <AlbumArtistCredits album={album} className="music-detail-credit" linkClassName="music-detail-credit" />
            {year && <span>{year}</span>}
            <span>{pluralize(album.trackCount ?? tracks.length, "song")}</span>
            {totalMs > 0 && <span>{formatTotalDuration(totalMs)}</span>}
            <ProviderBadge provider={album.provider} />
            <AvailabilityBadge kind={album.playback} />
          </>
        )}
        actions={(
          <>
            <PlaybackActions tracks={catalogQueue(tracks)} emptyReason="None of this album's tracks can be played" />
            <ExternalLink url={album.externalUrl} label={`Open on ${PROVIDER_NAMES[album.provider]}`} />
          </>
        )}
        notes={(album.license || unplayable > 0) && (
          <>
            {album.license && <p>License: {album.license}</p>}
            {unplayable > 0 && <p>{pluralize(unplayable, "track")} can't be played.</p>}
          </>
        )}
      />
      <MusicSection title="Tracklist">
        {tracks.length > 0 ? (
          <CatalogTrackList tracks={tracks} columns={{}} numbered presentation="music" />
        ) : <EmptyState icon={Disc3} title="No tracks available" />}
      </MusicSection>
    </PageScroll>
  );
}
