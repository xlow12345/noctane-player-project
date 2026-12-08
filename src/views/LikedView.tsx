import { useMemo } from "react";
import { Heart } from "lucide-react";
import { VirtualTrackList } from "@/components/library/VirtualTrackList";
import { EmptyState } from "@/components/ui/EmptyState";
import { matchesTrack } from "@/library/search";
import { useTrackSort } from "@/library/trackSort";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { pluralize } from "@/utils/format";
import { LibraryGate } from "./LibraryGate";

export function LikedView() {
  return (
    <LibraryGate>
      <LikedContent />
    </LibraryGate>
  );
}

function LikedContent() {
  const liked = useLibraryStore((s) => s.likedTracks);
  const query = useNavigationStore((s) => s.query).trim();
  const visible = useMemo(() => liked.filter((t) => matchesTrack(t, query)), [liked, query]);
  const { sorted, sort, toggleSort } = useTrackSort(visible);

  if (liked.length === 0) {
    // INTEGRATION POINT: liking songs needs a backend like/unlike command (see LikeIndicator).
    return (
      <EmptyState
        icon={Heart}
        title="No liked songs yet"
        description="Songs you like will be collected here."
      />
    );
  }
  if (sorted.length === 0) {
    return <EmptyState icon={Heart} title="No matching songs" description={`Nothing matches “${query}”.`} />;
  }
  return (
    <>
      <p className="px-8 pb-2 text-xs text-fg-faint">{pluralize(sorted.length, "song")}</p>
      <VirtualTrackList tracks={sorted} sort={sort} onSort={toggleSort} />
    </>
  );
}
