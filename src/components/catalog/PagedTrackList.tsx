import { useState } from "react";
import { Loader2 } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { catalogApi } from "@/services/catalogApi";
import { errorMessage } from "@/services/libraryApi";
import type { CatalogTrack } from "@/types/catalog";
import { CatalogTrackList } from "./CatalogTrackList";

interface Props {
  query: string;
  /** The first page, as returned by the search. */
  tracks: CatalogTrack[];
  /** Per-provider cursors for the next page (empty when there is no more). */
  cursors: Record<string, string>;
}

/**
 * Search results with "Load more": each click asks every provider that still has results
 * for its next page. Remount with a `key` when the query changes.
 */
export function PagedTrackList({ query, tracks, cursors }: Props) {
  const [extra, setExtra] = useState<CatalogTrack[]>([]);
  const [next, setNext] = useState(cursors);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const seen = new Set(tracks.map((t) => t.key));
  const all = [...tracks, ...extra.filter((t) => !seen.has(t.key))];

  const more = async () => {
    setLoading(true);
    setError(null);
    try {
      const page = await catalogApi.searchMore(query, next);
      setExtra((current) => [...current, ...page.tracks]);
      setNext(page.trackCursors);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  };

  return (
    <div>
      <CatalogTrackList tracks={all} presentation="music" />
      {Object.keys(next).length > 0 && (
        <div className="flex items-center gap-3 py-4">
          <Button onClick={() => void more()} disabled={loading}>
            {loading && <Loader2 className="h-4 w-4 animate-spin" />}
            Load more songs
          </Button>
          {error && <span className="text-sm text-danger">{error}</span>}
        </div>
      )}
    </div>
  );
}
