import { useMemo } from "react";
import { Disc3 } from "lucide-react";
import { AlbumCard } from "@/components/library/Cards";
import { CardGrid, PageScroll } from "@/components/ui/Layout";
import { EmptyState } from "@/components/ui/EmptyState";
import { matchesText } from "@/library/search";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { pluralize } from "@/utils/format";
import { EmptyLibrary, LibraryGate } from "./LibraryGate";

export function AlbumsView() {
  return (
    <LibraryGate>
      <AlbumsContent />
    </LibraryGate>
  );
}

function AlbumsContent() {
  const albums = useLibraryStore((s) => s.albums);
  const query = useNavigationStore((s) => s.query).trim();
  const visible = useMemo(
    () => albums.filter((a) => matchesText(query, a.title, a.artistName)),
    [albums, query],
  );

  if (albums.length === 0) {
    return (
      <EmptyLibrary
        icon={Disc3}
        title="No albums yet"
        description="Albums are created from the tags of the music you import."
      />
    );
  }
  if (visible.length === 0) {
    return <EmptyState icon={Disc3} title="No matching albums" description={`Nothing matches “${query}”.`} />;
  }
  return (
    <PageScroll className="browse-page">
      <header className="browse-heading">
        <h1 className="app-page-heading">Albums</h1>
        <p>{pluralize(visible.length, "album")}</p>
      </header>
      <CardGrid>
        {visible.map((album) => (
          <AlbumCard key={album.id} album={album} />
        ))}
      </CardGrid>
    </PageScroll>
  );
}
