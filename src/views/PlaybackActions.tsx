import { Play, Shuffle } from "lucide-react";
import { Button } from "@/components/ui/Button";
import type { PlayerTrack } from "@/playback/types";
import { usePlayerStore } from "@/store/playerStore";

/**
 * Play / Shuffle for a list of tracks (album, artist, playlist). Disabled, with an
 * explanation, when nothing in the list can be played.
 */
export function PlaybackActions({ tracks, emptyReason, onShuffle }: { tracks: PlayerTrack[]; emptyReason?: string; onShuffle?: () => void }) {
  const { playQueue } = usePlayerStore.getState();
  const disabled = tracks.length === 0;
  return (
    <div className="flex gap-3" title={disabled ? (emptyReason ?? "Nothing here can be played") : undefined}>
      <Button variant="primary" disabled={disabled} onClick={() => playQueue(tracks, 0)}>
        <Play className="h-4 w-4 fill-current" />
        Play
      </Button>
      <Button disabled={disabled} onClick={onShuffle ?? (() => playQueue(tracks, 0, { shuffle: true }))}>
        <Shuffle className="h-4 w-4" />
        Shuffle
      </Button>
    </div>
  );
}
