import { useEffect } from "react";
import { AvailabilityBadge, ProviderBadge } from "@/components/catalog/badges";
import { AlbumArtistCredits } from "@/components/catalog/CatalogCards";
import { CatalogNotice } from "@/components/catalog/CatalogNotice";
import { CatalogTrackList } from "@/components/catalog/CatalogTrackList";
import { ExternalLink } from "@/components/catalog/ExternalLink";
import { Artwork } from "@/components/ui/Artwork";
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
  if (!data) return loading ? <div className="p-8 text-fg-dim">Loading albumâ€¦</div> : null;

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
  const artistIdentity = (t: (typeof tracks)[number]) => {
    const name = t.artistName?.trim().replace(/\s+/g, " ").toLowerCase() ?? "";
    if (name) return `name:${name}`;
    if (t.artistRef) return `ref:${t.artistRef.provider}:${t.artistRef.id}`;
    return "unknown";
  };
  // Missing artistRef is not treated as different when names clearly match.
  const showArtistColumn = new Set(tracks.map(artistIdentity)).size > 1;

  return (
    <PageScroll>
      <CatalogNotice stale={stale} onRetry={reload} />
      <div className="flex items-end gap-6 pb-8 pt-2">
        <Artwork src={album.artworkUrl} kind="album" className="h-48 w-48" />
        <div className="min-w-0 space-y-3">
          <div className="text-xs font-medium uppercase tracking-wide text-fg-faint">Album</div>
          <h1 className="truncate text-4xl font-bold">{album.title}</h1>
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-fg-dim">
            <AlbumArtistCredits album={album} className="font-medium text-fg" linkClassName="font-medium text-fg" />
            {year && <span>Â· {year}</span>}
            <span>Â· {pluralize(tracks.length, "song")}</span>
            {totalMs > 0 && <span>Â· {formatTotalDuration(totalMs)}</span>}
            <span>Â·</span>
            <ProviderBadge provider={album.provider} className="text-sm" />
            <AvailabilityBadge kind={album.playback} reason={undefined} />
          </div>
          <PlaybackActions tracks={catalogQueue(tracks)} emptyReason="None of this album's tracks can be played" />
          {album.license && (
            <p className="text-sm text-fg-faint" title="The license the rights holder published this recording under">
              License: {album.license}
            </p>
          )}
          {unplayable > 0 && (
            <p className="text-sm text-fg-faint">{pluralize(unplayable, "track")} can't be played.</p>
          )}
          <ExternalLink url={album.externalUrl} label={`Open on ${PROVIDER_NAMES[album.provider]}`} />
        </div>
      </div>

      <CatalogTrackList
        tracks={tracks}
        columns={{ album: false, artist: showArtistColumn }}
        numbered
      />
    </PageScroll>
  );
}
