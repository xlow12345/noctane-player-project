import { useMemo } from "react";
import { Music } from "lucide-react";
import { VirtualTrackList } from "@/components/library/VirtualTrackList";
import { EmptyState } from "@/components/ui/EmptyState";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { useDebouncedValue } from "@/hooks/useDebouncedValue";
import { useLibraryQuery } from "@/hooks/useLibraryQuery";
import { useTrackSort } from "@/library/trackSort";
import { libraryApi } from "@/services/libraryApi";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { pluralize } from "@/utils/format";
import { EmptyLibrary, LibraryGate } from "./LibraryGate";

const SEARCH_LIMIT = 1000;

export function SongsView() {
  return (
    <LibraryGate>
      <SongsContent />
    </LibraryGate>
  );
}

function SongsContent() {
  const allTracks = useLibraryStore((s) => s.tracks);
  const query = useDebouncedValue(useNavigationStore((s) => s.query), 200).trim();

  // The backend does the matching so it scales to large libraries.
  const search = useLibraryQuery(
    () => (query ? libraryApi.searchTracks(query, SEARCH_LIMIT) : Promise.resolve(null)),
    [query],
  );

  const source = useMemo(
    () => (query ? (search.data ?? []) : allTracks),
    [query, search.data, allTracks],
  );
  const { sorted, sort, toggleSort } = useTrackSort(source);

  if (allTracks.length === 0) {
    return (
      <EmptyLibrary
        icon={Music}
        title="No songs yet"
        description="Import a folder of music and your songs will appear here."
      />
    );
  }
  if (query && search.error) return <ErrorNotice title="Search failed" message={search.error} />;
  if (query && !search.loading && sorted.length === 0) {
    return <EmptyState icon={Music} title="No matching songs" description={`Nothing matches “${query}”.`} />;
  }

  return (
    <div className="browse-page browse-tracks">
      <header className="browse-heading">
        <h1 className="app-page-heading">Songs</h1>
        <p>
          {pluralize(sorted.length, "song")}
          {query && sorted.length >= SEARCH_LIMIT ? ` (showing the first ${SEARCH_LIMIT})` : ""}
        </p>
      </header>
      <VirtualTrackList tracks={sorted} sort={sort} onSort={toggleSort} presentation="music" label="Library songs" />
    </div>
  );
}
