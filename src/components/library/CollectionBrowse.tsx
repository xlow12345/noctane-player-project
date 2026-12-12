import { ListMusic, Search } from "lucide-react";
import type { ReactNode } from "react";
import { EmptyState } from "@/components/ui/EmptyState";
import { matchesText } from "@/library/search";
import { useNavigationStore } from "@/store/navigationStore";
import type { Playlist } from "@/types/music";
import { PlaylistCard } from "./Cards";

export function CollectionHeader({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <header className="collection-heading">
      <h1>{title}</h1>
      {children}
    </header>
  );
}

export function CollectionFilter({ label }: { label: string }) {
  const query = useNavigationStore((state) => state.query);
  const setQuery = useNavigationStore((state) => state.setQuery);
  return (
    <label className="collection-filter">
      <Search size={17} aria-hidden="true" />
      <input type="search" value={query} onChange={(event) => setQuery(event.target.value)} aria-label={label} placeholder={label} autoComplete="off" spellCheck={false} />
    </label>
  );
}

export function PlaylistCollection({ playlists, query }: { playlists: Playlist[]; query: string }) {
  const visible = query ? playlists.filter((playlist) => matchesText(query, playlist.name)) : playlists;
  if (!playlists.length) {
    return <EmptyState icon={ListMusic} title="No playlists yet" description="Saved playlists appear here. Playlist editing is unavailable in this build." />;
  }
  if (!visible.length) {
    return <EmptyState icon={ListMusic} title="No matching playlists" description={`Nothing matches “${query}”.`} />;
  }
  return (
    <div className="collection-playlists">
      {visible.map((playlist) => <PlaylistCard key={playlist.id} playlist={playlist} inlineMetadata />)}
    </div>
  );
}
