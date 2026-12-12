import { useCallback, useEffect, useRef, useState } from "react";
import { Disc3, ListMusic, Music, User } from "lucide-react";
import { assetUrl } from "@/utils/assets";
import { cn } from "@/utils/cn";
import { artworkLogWrite } from "@/services/perfApi";
import { artworkCacheApi } from "@/services/cacheApi";

export type ArtworkKind = "track" | "album" | "artist" | "playlist";

const PLACEHOLDER_ICONS = { track: Music, album: Disc3, artist: User, playlist: ListMusic };

const LOADED_URLS = new Set<string>();
const FAILED_URLS = new Set<string>();

export function __testResetCache() {
  LOADED_URLS.clear();
  FAILED_URLS.clear();
}

interface Props {
  path?: string | null;
  src?: string | null;
  kind: ArtworkKind;
  className?: string;
}

interface ArtworkState {
  loaded: boolean;
  failed: boolean;
  loading: boolean;
}

export function Artwork({ path, src: urlProp, kind, className }: Props) {
  const Icon = PLACEHOLDER_ICONS[kind];

  const assetSource = urlProp && /^(?:asset:\/\/localhost\/|https?:\/\/asset\.localhost\/)/i.test(urlProp) ? urlProp : null;
  const localDisplayUrl = path ? assetUrl(path) : assetSource;
  const remoteSource = urlProp && !assetSource && /^https?:\/\//i.test(urlProp) ? urlProp : null;

  const initialDisplayUrl = localDisplayUrl ?? remoteSource;

  artworkLogWrite(`artwork.resolved`, `kind=${kind} source=${initialDisplayUrl ?? "null"}`);

  const imgRef = useRef<HTMLImageElement>(null);
  const [state, setState] = useState<ArtworkState>(() => ({
    loaded: false,
    failed: FAILED_URLS.has(initialDisplayUrl ?? ""),
    loading: Boolean(initialDisplayUrl) && !FAILED_URLS.has(initialDisplayUrl ?? "") && !LOADED_URLS.has(initialDisplayUrl ?? ""),
  }));

  const [resolvedSource, setResolvedSource] = useState<string | null>(initialDisplayUrl);
  const leaseIdRef = useRef<string | null>(null);
  const heartbeatRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const isUnmounted = useRef(false);
  const retryCount = useRef(0);
  const sourceKeyRef = useRef<string | null>(null);

  const loadImage = useCallback((targetUrl: string) => {
    if (!targetUrl || FAILED_URLS.has(targetUrl)) return;
    if (LOADED_URLS.has(targetUrl)) {
      setState({ loaded: true, failed: false, loading: false });
      artworkLogWrite(`artwork.cache_hit`, `url=${targetUrl}`);
      return;
    }
    if (retryCount.current >= 2) {
      FAILED_URLS.add(targetUrl);
      setState({ loaded: false, failed: true, loading: false });
      return;
    }
    setState((prev) => ({ ...prev, loading: true, failed: false }));
    const img = new Image();
    img.onload = () => {
      LOADED_URLS.add(targetUrl);
      retryCount.current = 0;
      setState({ loaded: true, failed: false, loading: false });
      artworkLogWrite(`artwork.onload`, `url=${targetUrl} naturalWidth=${img.naturalWidth} naturalHeight=${img.naturalHeight} currentSrc=${img.currentSrc}`);
    };
    img.onerror = (e) => {
      retryCount.current += 1;
      if (retryCount.current >= 2) {
        FAILED_URLS.add(targetUrl);
        setState({ loaded: false, failed: true, loading: false });
        artworkLogWrite(`artwork.onerror`, `url=${targetUrl} retry=${retryCount.current}`);
      } else {
        setTimeout(() => loadImage(targetUrl), 500);
      }
    };
    img.src = targetUrl;
  }, []);

  useEffect(() => {
    sourceKeyRef.current = initialDisplayUrl ?? null;
    retryCount.current = 0;
    setResolvedSource(initialDisplayUrl ?? null);
    if (LOADED_URLS.has(initialDisplayUrl ?? "")) {
      setState({ loaded: true, failed: false, loading: false });
    } else if (FAILED_URLS.has(initialDisplayUrl ?? "")) {
      setState({ loaded: false, failed: true, loading: false });
    } else if (initialDisplayUrl) {
      setState({ loaded: false, failed: false, loading: true });
    } else {
      setState({ loaded: false, failed: false, loading: false });
    }
  }, [initialDisplayUrl]);

  useEffect(() => {
    if (!remoteSource) return;
    if (localDisplayUrl) return;

    let cancelled = false;
    isUnmounted.current = false;
    const currentSourceKey = initialDisplayUrl ?? null;
    sourceKeyRef.current = currentSourceKey;
    const remoteSrc = remoteSource;

    leaseIdRef.current = null;
    if (heartbeatRef.current) {
      clearInterval(heartbeatRef.current);
      heartbeatRef.current = null;
    }

    loadImage(remoteSource);

    async function acquireArtworkLease() {
      try {
        const result = await artworkCacheApi.acquireLease(remoteSrc, "catalog", remoteSrc);
        if (cancelled || isUnmounted.current || sourceKeyRef.current !== currentSourceKey) {
          if (result.lease_id) {
            void artworkCacheApi.releaseLease(result.lease_id);
          }
          return;
        }
        if (result.artwork.kind === "Local" && result.artwork.path) {
          const cachedLocalPath = assetUrl(result.artwork.path);
          setResolvedSource(cachedLocalPath);
          loadImage(cachedLocalPath);
          if (result.lease_id) {
            const leaseId = result.lease_id;
            leaseIdRef.current = leaseId;
            heartbeatRef.current = setInterval(() => {
              void artworkCacheApi.heartbeatLease(leaseId);
            }, 25_000);
          }
        }
      } catch (err) {
        artworkLogWrite(`artwork.acquire_lease_error`, `url=${remoteSrc} error=${String(err)}`);
      }
    }

    void acquireArtworkLease();

    return () => {
      cancelled = true;
      isUnmounted.current = true;
      if (heartbeatRef.current) {
        clearInterval(heartbeatRef.current);
        heartbeatRef.current = null;
      }
      const leaseId = leaseIdRef.current;
      leaseIdRef.current = null;
      if (leaseId) {
        void artworkCacheApi.releaseLease(leaseId);
      }
    };
  }, [remoteSource, localDisplayUrl, loadImage]);

  useEffect(() => {
    if (localDisplayUrl && !remoteSource) {
      loadImage(localDisplayUrl);
    }
  }, [localDisplayUrl, remoteSource, loadImage]);

  const showImage = state.loaded && !state.failed;

  return (
    <div className={cn("flex shrink-0 items-center justify-center overflow-hidden bg-elevated text-fg-faint", kind === "artist" ? "rounded-full" : "rounded-media", className)}>
      {showImage ? (
        <img
          ref={imgRef}
          key={resolvedSource}
          src={resolvedSource ?? undefined}
          alt=""
          decoding="async"
          draggable={false}
          onLoad={(e) => {
            const el = e.currentTarget;
            artworkLogWrite(`artwork.img_onload`, `url=${el.src} currentSrc=${el.currentSrc} naturalWidth=${el.naturalWidth} naturalHeight=${el.naturalHeight}`);
          }}
          onError={(e) => {
            const el = e.currentTarget;
            artworkLogWrite(`artwork.img_onerror`, `url=${el.src} currentSrc=${el.currentSrc} naturalWidth=${el.naturalWidth} naturalHeight=${el.naturalHeight}`);
          }}
          className="artwork-image h-full w-full object-cover"
        />
      ) : (
        <div className="flex h-full w-full items-center justify-center">
          {state.loading ? (
            <div className="h-2/5 w-2/5 rounded-full bg-hover" />
          ) : (
            <Icon className="h-2/5 w-2/5" strokeWidth={1.5} />
          )}
        </div>
      )}
    </div>
  );
}
