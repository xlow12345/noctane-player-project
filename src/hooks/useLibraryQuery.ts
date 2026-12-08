import { useEffect, useState } from "react";
import { errorMessage } from "@/services/libraryApi";
import { useLibraryStore } from "@/store/libraryStore";

interface QueryState<T> {
  data: T | null;
  loading: boolean;
  error: string | null;
}

/**
 * Runs a backend query and re-runs it whenever the library is refreshed
 * (e.g. after an import) or `deps` change. Remount with a `key` to reset.
 */
export function useLibraryQuery<T>(fetcher: () => Promise<T>, deps: unknown[] = []): QueryState<T> {
  const revision = useLibraryStore((s) => s.revision);
  const [state, setState] = useState<QueryState<T>>({ data: null, loading: true, error: null });

  useEffect(() => {
    let cancelled = false;
    setState((s) => ({ ...s, loading: true, error: null }));
    fetcher()
      .then((data) => !cancelled && setState({ data, loading: false, error: null }))
      .catch((e) => !cancelled && setState({ data: null, loading: false, error: errorMessage(e) }));
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [revision, ...deps]);

  return state;
}
