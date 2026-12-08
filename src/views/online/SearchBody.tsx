import { Loader2, Search } from "lucide-react";
import { CatalogNotice } from "@/components/catalog/CatalogNotice";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { PageScroll } from "@/components/ui/Layout";
import type { SearchResults } from "@/types/catalog";
import { useOnlineSearch } from "./useOnlineSearch";

interface Props {
  /** What the page shows for this kind of result, e.g. "songs". */
  noun: string;
  hasResults: (results: SearchResults) => boolean;
  children: (results: SearchResults) => React.ReactNode;
}

/** The page body while an online search is active: loading, error, empty and results. */
export function SearchBody({ noun, hasResults, children }: Props) {
  const { query, data, stale, loading, error, reload } = useOnlineSearch();

  if (error && !data) return <ErrorNotice title="Search failed" message={error} onRetry={reload} />;
  if (!data) {
    return (
      <div className="flex flex-1 items-center justify-center gap-2 text-fg-dim">
        <Loader2 className="h-4 w-4 animate-spin" /> Searching for “{query}”…
      </div>
    );
  }
  if (!hasResults(data)) {
    return (
      <EmptyState
        icon={Search}
        title={`No ${noun} found`}
        description={`Nothing matched “${data.query}” in the connected music sources.`}
      />
    );
  }
  return (
    <PageScroll className={loading ? "opacity-70 transition-opacity" : undefined}>
      <CatalogNotice stale={stale} providers={data.providers} onRetry={reload} />
      {children(data)}
    </PageScroll>
  );
}
