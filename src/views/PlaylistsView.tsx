import { useMemo } from "react";
import { ListMusic } from "lucide-react";
import { PlaylistCard } from "@/components/library/Cards";
import { CardGrid, PageScroll } from "@/components/ui/Layout";
import { EmptyState } from "@/components/ui/EmptyState";
import { matchesText } from "@/library/search";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { LibraryGate } from "./LibraryGate";

export function PlaylistsView() {
  return (
    <LibraryGate>
      <PlaylistsContent />
    </LibraryGate>
  );
}

function PlaylistsContent() {
  const playlists = useLibraryStore((s) => s.playlists);
  const query = useNavigationStore((s) => s.query).trim();
  const visible = useMemo(() => playlists.filter((p) => matchesText(query, p.name)), [playlists, query]);

  if (playlists.length === 0) {
    return (
      <EmptyState
        icon={ListMusic}
        title="No playlists yet"
        description="Playlist create, rename, delete, and track-write commands are not available in the SQLite backend yet."
      />
    );
  }
  if (visible.length === 0) {
    return <EmptyState icon={ListMusic} title="No matching playlists" description={`Nothing matches “${query}”.`} />;
  }
  return (
    <PageScroll>
      <CardGrid>
        {visible.map((playlist) => (
          <PlaylistCard key={playlist.id} playlist={playlist} artworkPath={playlist.artworkPath} />
        ))}
      </CardGrid>
    </PageScroll>
  );
}
