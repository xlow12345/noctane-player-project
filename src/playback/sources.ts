import type { CatalogTrack } from "@/types/catalog";
import type { Track } from "@/types/music";
import { usePlayerStore } from "@/store/playerStore";
import { assetUrl } from "@/utils/assets";
import { artworkLogWrite } from "@/services/perfApi";
import { releaseYear } from "@/utils/format";
import type { PlayerTrack } from "./types";

export function fromLocal(track: Track): PlayerTrack | null {
  if (!track.filePath) return null;
  return {
    id: `local:${track.id}`,
    title: track.title,
    artistName: track.artistName,
    albumTitle: track.albumTitle,
    year: track.year,
    artworkSrc: track.artworkPath ? assetUrl(track.artworkPath) : null,
    durationMs: track.durationMs,
    source: { kind: "local", filePath: track.filePath },
    artistRoute: track.artistId !== null ? { page: "artist", id: track.artistId } : null,
    albumRoute: track.albumId !== null ? { page: "album", id: track.albumId } : null,
  };
}

export function isPlayable(track: CatalogTrack): boolean {
  return track.playback.kind === "full";
}

/** Returns null for tracks that have no valid full-length playback source. */
export function fromCatalog(track: CatalogTrack): PlayerTrack | null {
  // Only complete tracks can be queued; anything else is simply not playable.
  if (track.playback.kind !== "full") return null;
  artworkLogWrite(`playback.fromCatalog`, `key=${track.key} artworkUrl=${track.artworkUrl} => artworkSrc=${track.artworkUrl}`);
  return {
    id: track.key,
    title: track.title,
    artistName: track.artistName,
    albumTitle: track.albumTitle,
    year: releaseYear(track.releaseDate),
    explicit: track.explicit,
    artworkSrc: track.artworkUrl,
    durationMs: track.durationMs,
    source: {
      kind: "catalog",
      provider: track.provider,
      providerId: track.providerId,
      playback: "full",
      releaseId: track.provider === "massive" ? (track.albumRef?.id ?? null) : null,
    },
    artistRoute: track.artistRef
      ? { page: "catalogArtist", provider: track.artistRef.provider, id: track.artistRef.id }
      : null,
    albumRoute: track.albumRef
      ? { page: "catalogAlbum", provider: track.albumRef.provider, id: track.albumRef.id }
      : null,
    externalUrl: track.externalUrl,
  };
}

export function localQueue(tracks: Track[]): PlayerTrack[] {
  return tracks.map(fromLocal).filter((t): t is PlayerTrack => t !== null);
}

export function catalogQueue(tracks: CatalogTrack[]): PlayerTrack[] {
  return tracks.map(fromCatalog).filter((t): t is PlayerTrack => t !== null);
}

/** Plays a list of local tracks starting at `index` (tracks without a file are skipped). */
export function playLocalTracks(tracks: Track[], index: number) {
  const queue = localQueue(tracks);
  const start = queue.findIndex((t) => t.id === `local:${tracks[index]?.id}`);
  if (start >= 0) usePlayerStore.getState().playQueue(queue, start);
}

/** Plays a single catalog track in a fresh queue, then lets autoplay fill in recommendations. */
export function playSingleTrack(track: CatalogTrack) {
  const playerTrack = fromCatalog(track);
  if (!playerTrack) return;
  usePlayerStore.getState().playQueue([playerTrack], 0);
  // Always try to extend the queue with recommendations, even if startCurrent
  // fails (e.g. engine unavailable). Keeps the queue non-empty while playing.
  void usePlayerStore.getState().ensureQueueHasTracks();
}
