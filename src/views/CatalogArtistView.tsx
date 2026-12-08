import { useEffect, useRef, useState } from "react";
import { Loader2, Users } from "lucide-react";
import { AvailabilityBadge, ProviderBadge } from "@/components/catalog/badges";
import { CatalogAlbumCard } from "@/components/catalog/CatalogCards";
import { CatalogTrackList } from "@/components/catalog/CatalogTrackList";
import { CatalogNotice } from "@/components/catalog/CatalogNotice";
import { ExternalLink } from "@/components/catalog/ExternalLink";
import { Artwork } from "@/components/ui/Artwork";
import { Button } from "@/components/ui/Button";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { CardGrid, PageScroll, SectionTitle } from "@/components/ui/Layout";
import { useCatalogQuery } from "@/hooks/useCatalogQuery";
import { catalogQueue } from "@/playback/sources";
import { catalogApi } from "@/services/catalogApi";
import { detailCache } from "@/services/detailCache";
import { errorMessage } from "@/services/libraryApi";
import { PROVIDER_NAMES, type AlbumDetail, type CatalogAlbum, type CatalogArtist, type ArtistDetail, type ProviderId } from "@/types/catalog";
import { pluralize } from "@/utils/format";
import { PlaybackActions } from "./PlaybackActions";

const isDev = Boolean((import.meta as unknown as { env?: { DEV?: boolean } }).env?.DEV);
const diag = (event: string, details: string) => {
  if (isDev) {
    try { console.log(`[F1.7-diag][${event}] ${details}`); } catch { /* ignore */ }
  }
};

const METADATA_ONLY = "Metadata only: this provider never plays audio";

const artistCacheKey = (provider: ProviderId, id: string) =>
  `artist:${provider}:${id}`;

function discographyFirstPageSignature(first: CatalogAlbum[]): string {
  // Deterministic signature of displayed first-page metadata to detect refreshes
  // without expensive serialization; \u0001/\u0002 are unlikely in fields.
  return first
    .map((a) =>
      [
        a.key,
        a.title,
        a.artworkUrl ?? "",
        a.releaseType ?? "",
        a.artistName ?? "",
        a.releaseDate ?? "",
        a.trackCount ?? "",
      ].join("\u0001"),
    )
    .join("\u0002");
}

/** The artist's releases, loading the rest of a large discography page by page. */
function Discography({
  provider,
  id,
  artistName,
  first,
  next,
  total,
  singlesDiscographyEndpoint,
}: {
  provider: ProviderId;
  id: string;
  artistName?: string | null;
  first: CatalogAlbum[];
  next: string | null;
  total: number | null;
  singlesDiscographyEndpoint?: { browseId: string; params: string } | null;
}) {
  const [albums, setAlbums] = useState(first);
  const [cursor, setCursor] = useState(next);
  const [count, setCount] = useState(total);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const payloadKeyRef = useRef<string | null>(null);
  const loadRequestRef = useRef(0);

  useEffect(() => {
    const payloadKey = `${provider}:${id}|${next ?? ""}|${total ?? ""}|${discographyFirstPageSignature(first)}`;
    if (payloadKeyRef.current === payloadKey) return;
    payloadKeyRef.current = payloadKey;
    // Actual first-page payload changed: invalidate in-flight pagination and reset consistently.
    loadRequestRef.current += 1;
    setAlbums(first);
    setCursor(next);
    setCount(total);
    setError(null);
    setLoading(false);
  }, [provider, id, first, next, total]);

  // Fetch verified Singles & EPs discography releases (exact endpoint from artist response) without blocking UI.
  useEffect(() => {
    const ep = singlesDiscographyEndpoint;
    if (
      provider !== "youtubemusic" ||
      !ep?.browseId ||
      !ep?.params ||
      ep.browseId !== `MPAD${id}`
    ) {
      return;
    }
    const requestArtist = `${provider}:${id}`;
    let cancelled = false;
    void catalogApi
      .artistSinglesDiscography(provider, id, artistName, ep.browseId, ep.params)
      .then((extra) => {
        if (cancelled) return;
        // Prevent stale responses from an old artist page from overwriting the current artist.
        if (requestArtist !== `${provider}:${id}`) return;
        if (!Array.isArray(extra) || extra.length === 0) return;
        setAlbums((current) => {
          const seen = new Set(current.map((a) => a.key));
          const added = extra.filter((a) => a && !seen.has(a.key));
          return added.length ? [...current, ...added] : current;
        });
      })
      .catch(() => {
        // Do not clear already displayed releases on error.
      });
    return () => {
      cancelled = true;
    };
  }, [provider, id, artistName, singlesDiscographyEndpoint?.browseId, singlesDiscographyEndpoint?.params]);

  const more = async () => {
    const requestId = ++loadRequestRef.current;
    setLoading(true);
    setError(null);
    try {
      const page = await catalogApi.artistAlbums(provider, id, cursor);
      if (requestId !== loadRequestRef.current) return;
      setAlbums((current) => {
        const seen = new Set(current.map((a) => a.key));
        const added = page.items.filter((a) => !seen.has(a.key));
        return added.length ? [...current, ...added] : current;
      });
      setCursor(page.next);
      setCount((c) => page.total ?? c);
    } catch (e) {
      if (requestId !== loadRequestRef.current) return;
      setError(errorMessage(e));
    } finally {
      if (requestId === loadRequestRef.current) setLoading(false);
    }
  };

  const hasCategories = albums.some((a) => !!a.releaseType);
  const sections: { title: string; items: CatalogAlbum[] }[] = [];
  if (hasCategories) {
    const albumsList = albums.filter((a) => a.releaseType === "album");
    const singlesList = albums.filter((a) => a.releaseType === "single" || a.releaseType === "ep" || a.releaseType === "single_ep");
    const otherList = albums.filter((a) => a.releaseType !== "album" && a.releaseType !== "single" && a.releaseType !== "ep" && a.releaseType !== "single_ep");
    if (albumsList.length) sections.push({ title: "Albums", items: albumsList });
    if (singlesList.length) sections.push({ title: "Singles & EPs", items: singlesList });
    if (otherList.length) sections.push({ title: "Releases", items: otherList });
  } else {
    sections.push({ title: "Discography", items: albums });
  }

  const showCompletenessNote = !cursor && (count == null || albums.length < count);
  const knownTotal = count != null ? count : null;

  return (
    <section>
      {!hasCategories && (
        <SectionTitle count={knownTotal ?? undefined}>Discography</SectionTitle>
      )}
      {!hasCategories && knownTotal != null && (
        <div className="mb-4 text-sm text-fg-faint">
          Showing {albums.length} of {knownTotal} releases
        </div>
      )}
      {sections.map((section) => (
        <div key={section.title} className="mb-8 last:mb-0">
          {hasCategories && <SectionTitle count={section.items.length}>{section.title}</SectionTitle>}
          <CardGrid>
            {section.items.map((a) => (
              <CatalogAlbumCard key={a.key} album={a} />
            ))}
          </CardGrid>
        </div>
      ))}
      {hasCategories && knownTotal != null && (
        <div className="pb-2 text-sm text-fg-faint">
          Showing {albums.length} of {knownTotal} releases
        </div>
      )}
      {cursor && (
        <div className="flex items-center gap-3 py-6">
          <Button onClick={() => void more()} disabled={loading}>
            {loading && <Loader2 className="h-4 w-4 animate-spin" />}
            Show more releases
          </Button>
          <span className="text-sm text-fg-faint">
            Showing {albums.length}
            {knownTotal != null ? ` of ${knownTotal}` : ""}
          </span>
          {error && <span className="text-sm text-danger">{error}</span>}
        </div>
      )}
      {showCompletenessNote && (
        <div className="py-2 text-sm text-fg-faint">
          Lista poate fi incompletă. Sursa nu oferă momentan o opțiune de încărcare a altor lansări.
        </div>
      )}
    </section>
  );
}

export function CatalogArtistView({ provider, id }: { provider: ProviderId; id: string }) {
  const cacheKey = artistCacheKey(provider, id);
  const cached = detailCache.get<ArtistDetail>(cacheKey);

  useEffect(() => {
    diag("artist.view.mount", `provider=${provider} id=${id} cache_hit=${cached != null}`);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [provider, id]);

  const { data, stale, loading, error, reload } = useCatalogQuery(
    () => catalogApi.artist(provider, id),
    [provider, id],
    true,
    cached,
  );

  useEffect(() => {
    if (data) {
      diag(
        "artist.view.received",
        `provider=${provider} id=${id} stale=${stale} loading=${loading} artist_name=${data.artist.name} image_url_present=${data.artist.imageUrl != null} top_tracks.len=${data.topTracks.length} albums.len=${data.albums.length}`,
      );
    }
    if (error && !data) {
      diag("artist.view.error", `provider=${provider} id=${id} error=${error}`);
    }
  }, [data, stale, loading, error, provider, id]);

  if (error && !data) return <ErrorNotice title="Can't open this artist" message={error} onRetry={reload} />;
  if (!data) return loading ? <div className="p-8 text-fg-dim">Loading artist…</div> : null;

  // Cache fresh results for instant remounts.
  if (data && !stale && !loading) {
    detailCache.set(cacheKey, data);
  }

  const { artist, topTracks, albums } = data;

  diag(
    "artist.view.render",
    `provider=${provider} id=${id} stale=${stale} artist_name=${artist.name} image_url_present=${artist.imageUrl != null} top_tracks.len=${topTracks.length} albums.len=${albums.length}`,
  );

  // albumsTotal is the provider-listed release total when known (compatible with displayed discography).
  // artist.albumCount is an album-only count and may not match a categorized discography; avoid using it
  // as the header total to prevent contradictions. Without a trustworthy total, show loaded releases.
  const discographyTotal = data.albumsTotal;
  const releaseCountLabel =
    albums.length > 0
      ? discographyTotal != null
        ? `${albums.length} of ${discographyTotal} ${discographyTotal === 1 ? "release" : "releases"}`
        : `${albums.length} ${albums.length === 1 ? "release" : "releases"}`
      : null;

  const playable = catalogQueue(topTracks);
  return (
    <PageScroll>
      <CatalogNotice stale={stale} onRetry={reload} />
      <div className="flex items-end gap-6 pb-8 pt-2">
        <Artwork src={artist.imageUrl} kind="artist" className="h-40 w-40" />
        <div className="min-w-0 space-y-3">
          <div className="text-xs font-medium uppercase tracking-wide text-fg-faint">Artist</div>
          <h1 className="truncate text-4xl font-bold">{artist.name}</h1>
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-fg-dim">
            {artist.followers ? <span>{pluralize(artist.followers, "follower")}</span> : null}
            {releaseCountLabel ? <span>{releaseCountLabel}</span> : null}
            <ProviderBadge provider={artist.provider} className="text-sm" />
            <AvailabilityBadge kind={artist.playback} reason={undefined} />
          </div>
          <PlaybackActions tracks={playable} emptyReason="None of this artist's tracks can be played" />
          <ExternalLink url={artist.externalUrl} label={`Open on ${PROVIDER_NAMES[artist.provider]}`} />
        </div>
      </div>

      {topTracks.length > 0 && (
        <section className="mb-10">
          <SectionTitle count={topTracks.length}>Top tracks</SectionTitle>
          <CatalogTrackList tracks={topTracks} columns={{ album: true }} numbered />
        </section>
      )}

      {albums.length > 0 && (
        <Discography
          key={`${artist.provider}:${artist.providerId}`}
          provider={artist.provider}
          id={artist.providerId}
          artistName={artist.name}
          first={albums}
          next={data.albumsNext}
          total={data.albumsTotal}
          singlesDiscographyEndpoint={data.singlesDiscographyEndpoint ?? null}
        />
      )}

      {topTracks.length === 0 && albums.length === 0 && (
        <div className="flex items-center gap-3 rounded-lg bg-elevated px-4 py-6 text-fg-dim">
          <Users className="h-5 w-5 shrink-0 text-fg-faint" />
          <span>
            {PROVIDER_NAMES[artist.provider]} has no public tracks or albums for this artist. It may be a profile
            without uploaded music.
          </span>
        </div>
      )}
    </PageScroll>
  );
}
