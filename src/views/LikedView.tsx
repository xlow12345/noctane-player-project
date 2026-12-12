import { useMemo } from "react";
import { Heart } from "lucide-react";
import { CollectionFilter } from "@/components/library/CollectionBrowse";
import { VirtualTrackList } from "@/components/library/VirtualTrackList";
import { EmptyState } from "@/components/ui/EmptyState";
import { MusicDetailHeader, MusicSection } from "@/components/ui/MusicPage";
import { matchesTrack } from "@/library/search";
import { useTrackSort } from "@/library/trackSort";
import { localQueue } from "@/playback/sources";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";
import { PlaybackActions } from "./PlaybackActions";

export function LikedView() {
  return (
    <LibraryGate collection>
      <LikedContent />
    </LibraryGate>
  );
}

function LikedContent() {
  const liked = useLibraryStore((state) => state.likedTracks);
  const query = useNavigationStore((state) => state.query).trim();
  const visible = useMemo(() => query ? liked.filter((track) => matchesTrack(track, query)) : liked, [liked, query]);
  const { sorted, sort, toggleSort } = useTrackSort(visible);
  const playerTracks = useMemo(() => localQueue(sorted), [sorted]);
  return (
    <div className="collection-page collection-liked">
      <div className="collection-chrome">
        <MusicDetailHeader
          kind="liked"
          title="Liked Songs"
          cover={<div className="music-detail-cover liked-cover" aria-hidden="true"><Heart /></div>}
          metadata={<span>{pluralize(liked.length, "song")}</span>}
          actions={<PlaybackActions tracks={playerTracks} emptyReason="No liked songs to play" />}
        />
      </div>
      <MusicSection title="Songs" count={query ? sorted.length : undefined} className="collection-track-section" action={liked.length > 0 && <CollectionFilter label="Filter liked songs" />}>
        {sorted.length > 0 ? (
          <VirtualTrackList tracks={sorted} sort={sort} onSort={toggleSort} presentation="music" label="Liked tracks" />
        ) : (
          <EmptyState icon={Heart} title={liked.length ? "No matching songs" : "No liked songs yet"} description={liked.length ? `Nothing matches “${query}”.` : "Saved likes appear here. Adding or removing likes is unavailable in this build."} />
        )}
      </MusicSection>
    </div>
  );
}
