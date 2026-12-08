import { catalogApi } from "@/services/catalogApi";
import { perfLogEvent } from "@/services/perfApi";
import type { CatalogTrack, ProviderId } from "@/types/catalog";
import { fromCatalog } from "@/playback/sources";
import type { PlayerTrack } from "./types";

/**
 * Recommendation engine for infinite queue / autoplay.
 *
 * Given a seed track, returns up to `limit` recommended CatalogTrack objects,
 * ranked by relevance:
 *
 *   1. Related/watch-next tracks from YouTube Music InnerTube `/next` endpoint
   *   2. Same artist top tracks (artist detail page)
   *   3. Same album tracks (album detail page)
   *
 * All recommendations are full-length tracks only. Tracks whose keys appear in
 * `exclude` are skipped, so callers can dedupe against the current queue and
 * recently played set.
 *
 * If a backend call fails, that strategy is silently skipped and the next one
 * is tried. No fake data is ever synthesized. Recommendations are never
 * constructed from generic search results, which can return unrelated music.
 */

export interface RecommendationContext {
  /** Track keys already in the queue or recently played – these are skipped. */
  exclude: Set<string>;
  /** Maximum number of recommendations to return. */
  limit: number;
}

/** Minimal seed info needed for recommendation lookup. */
export interface RecommendationSeed {
  id: string;
  title: string;
  artistName: string | null;
  provider: ProviderId | null;
  artistRef: { provider: ProviderId; id: string } | null;
  albumRef: { provider: ProviderId; id: string } | null;
}

/**
 * Convert a PlayerTrack into a RecommendationSeed for the recommendation engine.
 */
export function trackToSeed(track: PlayerTrack): RecommendationSeed {
  const provider = track.source.kind === "catalog" ? track.source.provider : null;
  // Use the raw provider ID (e.g. YouTube video ID) as the seed ID, not the
  // entity key ("youtubemusic:VIDEO_ID"). WatchNext expects a bare video ID.
  const providerId = track.source.kind === "catalog" ? track.source.providerId : null;
  const artistId =
    track.artistRoute && "id" in track.artistRoute ? String(track.artistRoute.id) : null;
  const albumId =
    track.albumRoute && "id" in track.albumRoute ? String(track.albumRoute.id) : null;
  const seed = {
    id: providerId ?? track.id,
    title: track.title,
    artistName: track.artistName,
    provider,
    artistRef:
      provider && artistId ? { provider, id: artistId } : null,
    albumRef:
      provider && albumId ? { provider, id: albumId } : null,
  };

  // Stage 1 diagnostic: confirm the seed received by the recommendation engine.
  perfLogEvent(crypto.randomUUID(), provider, "recommend.seed_built", JSON.stringify({
    track_id: track.id,
    seed_id: seed.id,
    title: seed.title,
    artist: seed.artistName,
    provider: seed.provider,
    artist_ref: seed.artistRef,
    album_ref: seed.albumRef,
  }));

  return seed;
}

/**
 * Get related/watch-next tracks for a YouTube Music video ID via the
 * InnerTube /youtubei/v1/next endpoint. This is the primary recommendation
 * source because it returns tracks that are genuinely related to what the
 * user is listening to (same artist, similar style, etc.).
 */
async function fetchRelatedTracks(
  provider: ProviderId,
  videoId: string,
  limit: number,
): Promise<CatalogTrack[]> {
  if (provider !== "youtubemusic") return [];
  const opId = crypto.randomUUID();
  perfLogEvent(opId, "youtubemusic", "recommend.watchnext_request", JSON.stringify({ video_id: videoId, limit }));
  const tracks = await catalogApi.watchNext(provider, videoId);
  perfLogEvent(opId, "youtubemusic", "recommend.watchnext_response", JSON.stringify({
    video_id: videoId,
    status: "ok",
    parsed_count: tracks.length,
    tracks: tracks.slice(0, 10).map((t) => ({ title: t.title, artist: t.artistName })),
  }));
  return tracks.slice(0, limit);
}

/**
 * Get up to `limit` tracks by the same artist from the artist detail page.
 */
async function fetchSameArtistTracks(
  provider: ProviderId,
  artistId: string,
  exclude: Set<string>,
  limit: number,
  opId: string,
): Promise<CatalogTrack[]> {
  const detail = await catalogApi.artist(provider, artistId);
  const data = detail.data;
  if (!data) return [];
  const tracks: CatalogTrack[] = [];
  for (const t of data.topTracks || []) {
    if (t.playback.kind !== "full") {
      perfLogEvent(opId, provider, "recommend.rejected", JSON.stringify({
        reason: "not_full_length", title: t.title, artist: t.artistName,
      }));
      continue;
    }
    if (exclude.has(t.key)) {
      perfLogEvent(opId, provider, "recommend.rejected", JSON.stringify({
        reason: "already_in_queue", title: t.title, artist: t.artistName,
      }));
      continue;
    }
    tracks.push(t);
    exclude.add(t.key);
    if (tracks.length >= limit) break;
  }
  return tracks;
}

/**
 * Get up to `limit` tracks from the same album.
 */
async function fetchSameAlbumTracks(
  provider: ProviderId,
  albumId: string,
  exclude: Set<string>,
  limit: number,
  opId: string,
): Promise<CatalogTrack[]> {
  const detail = await catalogApi.album(provider, albumId);
  const data = detail.data;
  if (!data) return [];
  const tracks: CatalogTrack[] = [];
  for (const t of data.tracks || []) {
    if (t.playback.kind !== "full") {
      perfLogEvent(opId, provider, "recommend.rejected", JSON.stringify({
        reason: "not_full_length", title: t.title, artist: t.artistName,
      }));
      continue;
    }
    if (exclude.has(t.key)) {
      perfLogEvent(opId, provider, "recommend.rejected", JSON.stringify({
        reason: "already_in_queue", title: t.title, artist: t.artistName,
      }));
      continue;
    }
    tracks.push(t);
    exclude.add(t.key);
    if (tracks.length >= limit) break;
  }
  return tracks;
}

export async function recommendTracks(
  seed: RecommendationSeed,
  ctx: RecommendationContext,
): Promise<CatalogTrack[]> {
  const results: CatalogTrack[] = [];
  const remaining = () => ctx.limit - results.length;
  const opId = crypto.randomUUID();

  // Stage 2 diagnostic: confirm the recommendation run started with the seed
  // and exclude set we expect.
  perfLogEvent(opId, seed.provider, "recommend.start", JSON.stringify({
    seed_id: seed.id,
    title: seed.title,
    artist: seed.artistName,
    provider: seed.provider,
    exclude_size: ctx.exclude.size,
    limit: ctx.limit,
  }));

  // --- Strategy 1: YouTube Music related/watch-next tracks (primary source) ---
  // This uses the /youtubei/v1/next endpoint which returns tracks that are
  // genuinely related to what the user is listening to (same artist, similar
  // style, same language, etc.). It is the closest equivalent to YouTube
  // Music's "Start Radio" feature.
  if (seed.provider === "youtubemusic" && seed.id && remaining() > 0) {
    perfLogEvent(opId, "youtubemusic", "recommend.strategy", JSON.stringify({ strategy: "watchnext" }));
    const related = await fetchRelatedTracks(seed.provider, seed.id, remaining());
    // Stage 4/5 diagnostic: log how many raw tracks came back and how many
    // survived parsing into CatalogTrack objects.
    perfLogEvent(opId, "youtubemusic", "recommend.watchnext_parsed", JSON.stringify({
      raw_count: related.length,
      titles: related.slice(0, 10).map((t) => ({ title: t.title, artist: t.artistName })),
    }));
    for (const t of related) {
      if (t.provider === seed.provider && t.providerId === seed.id) {
        perfLogEvent(opId, "youtubemusic", "recommend.rejected", JSON.stringify({
          reason: "is_seed", title: t.title, artist: t.artistName,
        }));
        continue;
      }
      if (ctx.exclude.has(t.key)) {
        perfLogEvent(opId, "youtubemusic", "recommend.rejected", JSON.stringify({
          reason: "already_in_queue", title: t.title, artist: t.artistName,
        }));
        continue;
      }
      perfLogEvent(opId, "youtubemusic", "recommend.accepted", JSON.stringify({
        strategy: "watchnext", title: t.title, artist: t.artistName,
      }));
      results.push(t);
      ctx.exclude.add(t.key);
      if (remaining() === 0) break;
    }
  }

  // --- Strategy 2: Same artist top tracks ---
  if (seed.artistRef && remaining() > 0) {
    perfLogEvent(opId, seed.artistRef.provider, "recommend.strategy", JSON.stringify({ strategy: "same_artist" }));
    const artistTracks = await fetchSameArtistTracks(
      seed.artistRef.provider,
      seed.artistRef.id,
      ctx.exclude,
      remaining(),
      opId,
    );
    for (const t of artistTracks) {
      perfLogEvent(opId, seed.artistRef.provider, "recommend.accepted", JSON.stringify({
        strategy: "same_artist", title: t.title, artist: t.artistName,
      }));
      results.push(t);
      if (remaining() === 0) break;
    }
  }

  // --- Strategy 3: Same album tracks ---
  if (seed.albumRef && remaining() > 0) {
    perfLogEvent(opId, seed.albumRef.provider, "recommend.strategy", JSON.stringify({ strategy: "same_album" }));
    const albumTracks = await fetchSameAlbumTracks(
      seed.albumRef.provider,
      seed.albumRef.id,
      ctx.exclude,
      remaining(),
      opId,
    );
    for (const t of albumTracks) {
      perfLogEvent(opId, seed.albumRef.provider, "recommend.accepted", JSON.stringify({
        strategy: "same_album", title: t.title, artist: t.artistName,
      }));
      results.push(t);
      if (remaining() === 0) break;
    }
  }

  perfLogEvent(opId, seed.provider ?? "unknown", "recommend.complete", JSON.stringify({
    requested: ctx.limit,
    returned: results.length,
    titles: results.slice(0, 10).map((t) => ({ title: t.title, artist: t.artistName })),
  }));

  return results;
}

/**
 * Convert recommended CatalogTrack[] into PlayerTrack[] suitable for the queue.
 * Returns null for tracks that aren't full-length playable.
 */
export function toPlayerTracks(tracks: CatalogTrack[]): PlayerTrack[] {
  const out: PlayerTrack[] = [];
  for (const t of tracks) {
    const pt = fromCatalog(t);
    if (pt) out.push(pt);
  }
  return out;
}
