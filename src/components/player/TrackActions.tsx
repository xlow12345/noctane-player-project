import { Heart } from "lucide-react";
import { ShareButton } from "@/components/ui/ShareButton";
import type { PlayerTrack } from "@/playback/types";
import { useLibraryStore } from "@/store/libraryStore";

export function TrackActions({ track }: { track: PlayerTrack }) {
  const liked = useLibraryStore((s) => track.source.kind === "local" &&
    s.likedTracks.some(({ id }) => track.id === `local:${id}`));

  return (
    <div className="transport-track-actions" role="group" aria-label="Track actions">
      <button type="button" className="transport-control" aria-pressed={liked} data-active={liked || undefined}
        aria-label={liked ? "Liked" : "Like"} disabled title="Editing likes is unavailable">
        <Heart size={20} fill={liked ? "currentColor" : "none"} aria-hidden="true" />
      </button>
      <ShareButton kind="track" id={track.id} title={track.title} sub={track.artistName ?? undefined}
        artworkUrl={track.artworkSrc} className="transport-control transport-share" />
    </div>
  );
}
