import { useMemo, useState } from "react";
import type { Track } from "@/types/music";

export type SortKey = "title" | "artist" | "album" | "duration";
export interface SortState {
  key: SortKey | null;
  dir: "asc" | "desc";
}

const collator = new Intl.Collator(undefined, { sensitivity: "base", numeric: true });

/** Click cycle: ascending, descending, then back to the backend's default order. */
export function nextSort(current: SortState, key: SortKey): SortState {
  if (current.key !== key) return { key, dir: "asc" };
  if (current.dir === "asc") return { key, dir: "desc" };
  return { key: null, dir: "asc" };
}

function textOf(track: Track, key: SortKey): string | null {
  const v = key === "title" ? track.title : key === "artist" ? track.artistName : track.albumTitle;
  return v && v.trim() ? v : null;
}

export function sortTracks(tracks: Track[], sort: SortState): Track[] {
  const { key, dir } = sort;
  if (!key) return tracks;
  const sign = dir === "asc" ? 1 : -1;
  return [...tracks].sort((a, b) => {
    if (key === "duration") return (a.durationMs - b.durationMs) * sign || a.id - b.id;
    const x = textOf(a, key);
    const y = textOf(b, key);
    // Tracks with missing values always go last, in either direction.
    if (x === null || y === null) return x === y ? a.id - b.id : x === null ? 1 : -1;
    return collator.compare(x, y) * sign || a.id - b.id;
  });
}

export function useTrackSort(tracks: Track[]) {
  const [sort, setSort] = useState<SortState>({ key: null, dir: "asc" });
  const sorted = useMemo(() => sortTracks(tracks, sort), [tracks, sort]);
  return { sorted, sort, toggleSort: (key: SortKey) => setSort((s) => nextSort(s, key)) };
}
