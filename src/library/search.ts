import type { Track } from "@/types/music";

export const UNKNOWN_ARTIST = "Unknown Artist";

/** Every whitespace-separated word must appear in at least one of the fields. */
export function matchesText(query: string, ...fields: (string | null | undefined)[]): boolean {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) return true;
  const haystack = fields.filter(Boolean).join("\n").toLowerCase();
  return terms.every((t) => haystack.includes(t));
}

export function matchesTrack(track: Track, query: string): boolean {
  return matchesText(query, track.title, track.artistName, track.albumTitle);
}
