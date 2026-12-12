import { useMemo } from "react";
import { Users } from "lucide-react";
import { ArtistCard } from "@/components/library/Cards";
import { CardGrid, PageScroll } from "@/components/ui/Layout";
import { EmptyState } from "@/components/ui/EmptyState";
import { matchesText } from "@/library/search";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { pluralize } from "@/utils/format";
import { EmptyLibrary, LibraryGate } from "./LibraryGate";

export function ArtistsView() {
  return (
    <LibraryGate>
      <ArtistsContent />
    </LibraryGate>
  );
}

function ArtistsContent() {
  const artists = useLibraryStore((s) => s.artists);
  const query = useNavigationStore((s) => s.query).trim();
  const visible = useMemo(() => artists.filter((a) => matchesText(query, a.name)), [artists, query]);

  if (artists.length === 0) {
    return (
      <EmptyLibrary
        icon={Users}
        title="No artists yet"
        description="Artists are created from the tags of the music you import."
      />
    );
  }
  if (visible.length === 0) {
    return <EmptyState icon={Users} title="No matching artists" description={`Nothing matches “${query}”.`} />;
  }
  return (
    <PageScroll className="browse-page">
      <header className="browse-heading">
        <h1 className="app-page-heading">Artists</h1>
        <p>{pluralize(visible.length, "artist")}</p>
      </header>
      <CardGrid>
        {visible.map((artist) => (
          <ArtistCard key={artist.id} artist={artist} />
        ))}
      </CardGrid>
    </PageScroll>
  );
}
