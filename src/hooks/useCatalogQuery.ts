import { useEffect, useRef, useState } from "react";
import { errorMessage } from "@/services/libraryApi";
import type { Cached } from "@/types/catalog";

interface State<T> {
  data: T | null;
  stale: boolean;
  loading: boolean;
  error: string | null;
}

/**
 * Loads a cached catalog response. Re-runs when `deps` change or `reload()` is
 * called; pass `enabled: false` to skip.
 *
 * Existing data is preserved while a refresh is in flight, so the UI never
 * blanks to a loading state when navigating back to a page whose data we already
 * have. An `initialData` value can be supplied for instant-first-paint on remount.
 */
export function useCatalogQuery<T>(
  fetcher: () => Promise<Cached<T>>,
  deps: unknown[],
  enabled = true,
  initialData?: T,
) {
  const [state, setState] = useState<State<T>>({
    data: initialData ?? null,
    stale: false,
    loading: enabled && initialData === undefined,
    error: null,
  });
  const [attempt, setAttempt] = useState(0);
  // Tracks the in-flight request so stale responses can be ignored.
  const requestId = useRef(0);

  useEffect(() => {
    if (!enabled) {
      setState((s) => ({ ...s, loading: false, error: null }));
      return;
    }
    const myId = ++requestId.current;
    // Mark loading but keep showing existing data.
    setState((s) => ({ ...s, loading: true, error: null }));
    fetcher()
      .then((r) => {
        if (myId !== requestId.current) return;
        setState({ data: r.data, stale: r.stale, loading: false, error: null });
      })
      .catch((e) => {
        if (myId !== requestId.current) return;
        setState((s) => ({ data: s.data, stale: false, loading: false, error: errorMessage(e) }));
      });
    return () => {
      // No-op: cancellation is handled by requestId check above.
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, attempt, ...deps]);

  return { ...state, reload: () => setAttempt((n) => n + 1) };
}
