import { Trash2, SkipForward, SkipBack, Play, Pause, Shuffle, Repeat, Repeat1, ListMusic } from "lucide-react";
import { useEffect, useState, useRef, useCallback } from "react";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { Button } from "@/components/ui/Button";
import { UNKNOWN_ARTIST } from "@/library/search";
import { usePlayerStore } from "@/store/playerStore";
import { cn } from "@/utils/cn";
import { formatDuration } from "@/utils/format";
import type { PlayerTrack } from "@/playback/types";
import { perfLogEvent } from "@/services/perfApi";

export function QueuePanel() {
  const store = usePlayerStore();
  const {
    queue,
    index,
    status,
    autoplay,
    setAutoplay,
    cycleRepeat,
    toggleShuffle,
    repeat,
    shuffle,
    removeTrack,
    moveTrack,
    clearUpcoming,
    next,
    previous,
    toggle,
  } = store;

  const current = queue[index] ?? null;
  const upcoming = queue.slice(index + 1);

  // Stage 8 diagnostic: confirm QueuePanel is reading the same queue state the
  // store holds, and render it on every change so we can correlate inserts.
  const renderId = crypto.randomUUID();
  perfLogEvent(renderId, null, "queue.panel_render", JSON.stringify({
    index,
    queue_length: queue.length,
    current_id: current?.id ?? null,
    upcoming_count: upcoming.length,
    upcoming_ids: upcoming.map((t) => t.id),
  }));
  useEffect(() => {
    const opId = crypto.randomUUID();
    perfLogEvent(opId, null, "queue.contents", JSON.stringify({
      current: current ? { id: current.id, title: current.title, artist: current.artistName } : null,
      upcoming_count: upcoming.length,
      upcoming: upcoming.map((t) => ({ id: t.id, title: t.title, artist: t.artistName })),
      index,
      queue_length: queue.length,
    }));
  }, [queue, index, current, upcoming]);

  const handleDragStart = (e: React.DragEvent, fromIndex: number) => {
    e.dataTransfer.setData("application/x-noctane-track-index", String(fromIndex));
    e.dataTransfer.effectAllowed = "move";
  };

  const handleDragOver = (e: React.DragEvent) => {
    e.preventDefault();
    e.dataTransfer!.dropEffect = "move";
  };

  const handleDrop = (e: React.DragEvent, targetIndex: number) => {
    const fromIndex = Number(e.dataTransfer.getData("application/x-noctane-track-index"));
    if (fromIndex === targetIndex || fromIndex < 0 || targetIndex < 0) return;
    const { moveTrack } = usePlayerStore.getState();
    moveTrack(fromIndex, targetIndex);
  };

  return (
    <div className="lovable-queue-panel flex flex-col h-full bg-surface text-fg">
      <div className="flex items-center justify-between px-4 py-3 border-b border-line bg-surface/80">
        <h2 className="text-sm font-semibold text-fg">Queue</h2>
        <div className="flex items-center gap-2">
          <Button variant="ghost" onClick={() => setAutoplay(!autoplay)} className="h-8 px-2 text-xs">
            {autoplay ? "Autoplay On" : "Autoplay Off"}
          </Button>
          <Button variant="ghost" onClick={clearUpcoming} className="h-8 px-2 text-xs text-fg-faint">
            Clear
          </Button>
        </div>
      </div>

      {current ? (
        <div className="flex items-center gap-3 px-4 py-2 border-b border-line/50 bg-surface/50">
          <Artwork src={current.artworkSrc} kind="track" className="h-12 w-12" />
          <div className="min-w-0 flex-1">
            <div className="truncate text-sm font-medium text-fg">{current.title}</div>
            <div className="truncate text-xs text-fg-dim">
              <EntityLink route={current.artistRoute}>{current.artistName ?? UNKNOWN_ARTIST}</EntityLink>
            </div>
          </div>
          <div className="text-xs text-fg-dim text-right">{formatDuration(current.durationMs)}</div>
          <div className="ml-auto flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                // No-op - already playing this track
              }}
              className="text-fg-dim hover:text-fg"
              title="Playing now"
            >
              <span className="text-[10px] font-bold text-accent">Now</span>
            </button>
          </div>
        </div>
      ) : (
        <div className="px-4 py-8 text-center text-sm text-fg-faint">
          Nothing in queue
        </div>
      )}

      {upcoming.length > 0 ? (
        <div className="flex-1 overflow-y-auto px-2">
          <div className="px-3 py-2 text-xs font-semibold text-fg-faint uppercase tracking-wider">Up Next</div>
          <div className="space-y-1">
            {upcoming.map((track: PlayerTrack, i: number) => {
              const globalIndex = index + 1 + i;
              return (
                <div
                  key={track.id}
                  onDragStart={(e) => handleDragStart(e, globalIndex)}
                  onDragOver={handleDragOver}
                  onDrop={(e) => handleDrop(e, globalIndex)}
                  draggable
                  className={cn(
                    "flex items-center gap-3 px-3 py-2 rounded-md text-sm transition-colors",
                    globalIndex % 2 === 1 ? "bg-white/5" : "",
                    "cursor-pointer hover:bg-white/10",
                  )}
                >
                  <Artwork src={track.artworkSrc} kind="track" className="h-8 w-8" />
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm text-fg">{track.title}</div>
                    <div className="truncate text-xs text-fg-dim">
                      {track.artistName ?? UNKNOWN_ARTIST}
                    </div>
                  </div>
                  <div className="text-xs text-fg-dim">{formatDuration(track.durationMs)}</div>
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        usePlayerStore.getState().removeTrack(globalIndex);
                      }}
                      className="text-fg-dim hover:text-fg"
                      title="Remove"
                    >
                      <span className="text-[10px]">×</span>
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      ) : (
        <div className="flex-1 flex items-center justify-center text-sm text-fg-faint">
          Queue is empty. Play something to start.
        </div>
      )}

      <div className="border-t border-line px-4 py-3 bg-surface/80">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-xs">
            <span className="text-fg-dim">Repeat:</span>
            <Button
              variant="ghost"
              onClick={cycleRepeat}
              className={cn("h-7 w-7 p-0", repeat !== "off" ? "text-accent" : "text-fg-dim")}
            >
              {repeat === "one" ? <Repeat1 className="h-3 w-3" /> : <Repeat className="h-3 w-3" />}
            </Button>
          </div>
          <div className="flex items-center gap-2 text-xs">
            <span className="text-fg-dim">Shuffle:</span>
            <Button
              variant="ghost"
              onClick={toggleShuffle}
              className={cn("h-7 w-7 p-0", shuffle ? "text-accent" : "text-fg-dim")}
            >
              <Shuffle className="h-3 w-3" />
            </Button>
          </div>
          <div className="flex-1" />
          <button
            type="button"
            onClick={previous}
            disabled={index === 0 || queue.length === 0}
            className="flex items-center gap-1 text-xs text-fg-dim hover:text-fg disabled:opacity-40"
          >
            <SkipBack className="h-3 w-3" />
            Previous
          </button>
          <button
            type="button"
            onClick={toggle}
            className="flex items-center gap-1 text-xs text-accent hover:text-accent/90"
          >
            {status === "playing" ? <Pause className="h-3 w-3" /> : <Play className="h-3 w-3" />}
            {status === "loading" ? <span className="text-[10px]">Loading</span> : status === "paused" ? "Play" : "Idle"}
          </button>
          <button
            type="button"
            onClick={next}
            disabled={index >= queue.length - 1 && repeat !== "all"}
            className="flex items-center gap-1 text-xs text-fg-dim hover:text-fg disabled:opacity-40"
          >
            Next
            <SkipForward className="h-3 w-3" />
          </button>
        </div>
      </div>
    </div>
  );
}
