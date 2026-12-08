import { useEffect, useRef } from "react";
import { useDebouncedValue } from "@/hooks/useDebouncedValue";
import { useCatalogQuery } from "@/hooks/useCatalogQuery";
import { catalogApi } from "@/services/catalogApi";
import { searchCache } from "@/services/searchCache";
import { perfLogEvent } from "@/services/perfApi";
import { useNavigationStore } from "@/store/navigationStore";

/**
 * Online search driven by the shared top-bar query (debounced at 150ms).
 *
 * Cached results are shown instantly via `initialData`; a background refresh
 * updates them and updates the cache. Outdated responses are ignored by
 * `useCatalogQuery`'s request counter.
 */
export function useOnlineSearch() {
  const typed = useNavigationStore((s) => s.query);
  const query = useDebouncedValue(typed, 150).trim();
  const searchOpId = perfLogEventOpId();
  const activeTimerLabel = useRef<string | null>(null);

  const startTimer = (label: string) => {
    if (typeof window === "undefined") return;
    if (activeTimerLabel.current === label) return;
    if (activeTimerLabel.current) {
      try {
        console.timeEnd(activeTimerLabel.current);
      } catch {
        // ignore
      }
    }
    try {
      console.time(label);
      activeTimerLabel.current = label;
    } catch {
      activeTimerLabel.current = null;
    }
  };

  const endTimer = (label: string) => {
    if (typeof window === "undefined") return;
    if (activeTimerLabel.current !== label) return;
    try {
      console.timeEnd(label);
    } catch {
      // ignore
    }
    activeTimerLabel.current = null;
  };

  if (query) {
    perfLogEvent(searchOpId, null, "search.input_received", query);
    startTimer(`[search] ${query}`);
  }

  const cached = query ? searchCache.get(query) : null;

  const result = useCatalogQuery(
    () => catalogApi.search(query),
    [query],
    query.length > 0,
    cached,
  );

  // Keep the cache in sync with fresh results.
  useEffect(() => {
    if (query) {
      endTimer(`[search] ${query}`);
    }
    if (result.data && result.data.query === query && !result.stale && !result.loading) {
      searchCache.set(query, result.data);
      perfLogEvent(searchOpId, null, "search.results_rendered", result.data.query);
    }
  }, [result.data, query, result.stale, result.loading]);

  // End any active timer on unmount or query change cleanup.
  useEffect(() => {
    return () => {
      if (activeTimerLabel.current) {
        try {
          console.timeEnd(activeTimerLabel.current);
        } catch {
          // ignore
        }
        activeTimerLabel.current = null;
      }
    };
  }, [query]);

  return { query, ...result };
}

function perfLogEventOpId(): string {
  return "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (c) => {
    const r = (Math.random() * 16) | 0;
    const v = c === "x" ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}