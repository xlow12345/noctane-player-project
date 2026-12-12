import { CollectionFilter, CollectionHeader, PlaylistCollection } from "@/components/library/CollectionBrowse";
import { PageScroll } from "@/components/ui/Layout";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";

export function PlaylistsView() {
  return (
    <LibraryGate collection>
      <PlaylistsContent />
    </LibraryGate>
  );
}

function PlaylistsContent() {
  const playlists = useLibraryStore((state) => state.playlists);
  const query = useNavigationStore((state) => state.query).trim();
  return (
    <PageScroll className="music-page collection-standalone">
      <CollectionHeader title="Playlists"><span className="collection-count">{pluralize(playlists.length, "playlist")}</span></CollectionHeader>
      {playlists.length > 0 && <CollectionFilter label="Filter playlists" />}
      <PlaylistCollection playlists={playlists} query={query} />
    </PageScroll>
  );
}
