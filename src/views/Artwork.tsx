import { useState } from "react";
import { Pause, Play, Repeat, Repeat1, Shuffle, SkipBack, SkipForward, Volume2, VolumeX, ListMusic, ArrowLeft, Mic } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { SoundcloudAttribution } from "@/components/catalog/badges";
import { UNKNOWN_ARTIST } from "@/library/search";
import { currentTrack, usePlayerStore, useProgressStore } from "@/store/playerStore";
import { cn } from "@/utils/cn";
import { formatDuration } from "@/utils/format";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { RatingStars } from "@/components/ui/RatingStars";
import { LyricsPanel } from "@/components/ui/LyricsPanel";

function ControlButton({
  label,
  onClick,
  active,
  disabled,
  children,
}: {
  label: string;
  onClick: () => void;
  active?: boolean;
  disabled?: boolean;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      onClick={onClick}
      disabled={disabled}
      className={cn(
        "flex h-12 w-12 items-center justify-center rounded-full transition-all duration-200 disabled:cursor-not-allowed disabled:opacity-40",
        active ? "bg-accent text-accent-strong shadow-[0_0_30px_rgba(123,92,255,0.35)]" : "bg-white/10 text-fg-dim hover:bg-white/15 hover:text-fg",
      )}
    >
      {children}
    </button>
  );
}

export function NowPlayingView() {
  const track = usePlayerStore(currentTrack);
  const status = usePlayerStore((s) => s.status);
  const error = usePlayerStore((s) => s.error);
  const repeat = usePlayerStore((s) => s.repeat);
  const shuffle = usePlayerStore((s) => s.shuffle);
  const hasNext = usePlayerStore((s) => s.index < s.queue.length - 1 || s.repeat === "all");
  const { toggle, next, previous, cycleRepeat, toggleShuffle } = usePlayerStore.getState();

  const playing = status === "playing";
  const RepeatIcon = repeat === "one" ? Repeat1 : Repeat;

  return (
    <div className="fixed inset-0 z-50 bg-black/80 backdrop-blur-[20px] flex flex-col">
      {/* Header */}
      <div className="h-16 flex items-center justify-between px-8 z-20 relative">
        <button type="button" onClick={() => {}} className={cn("flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-fg hover:bg-white/15 hover:text-fg transition-all duration-200")}>
          <ArrowLeft className="h-5 w-5" />
        </button>
        <div className="flex items-center gap-4 text-sm text-fg-dim">
          <button className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 hover:bg-white/15 transition-colors"><Mic className="h-5 w-5" /></button>
          <button className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 hover:bg-white/15 transition-colors"><Mic className="h-5 w-5" /></button>
        </div>
        <button type="button" className={cn("flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-fg hover:bg-white/15 hover:text-fg transition-all duration-200")}>
          <ListMusic className="h-5 w-5" />
        </button>
      </div>

      {/* Visualizer + Artwork */}
      <div className="flex-1 flex items-center justify-center p-8 relative">
        <div className="absolute inset-0 -z-10 blur-[80px] opacity-60">
          {track?.artworkSrc && <img src={track.artworkSrc} className="w-full h-full object-cover" alt="" />}
        </div>

        <div className="relative z-10 flex flex-col items-center gap-6 max-w-[880px] w-full">
          <div className="flex flex-col items-center gap-6 w-full max-w-[340px]">
            <div className="relative group">
              <Artwork src={track?.artworkSrc} kind="track" className="h-48 w-48 rounded-2xl shadow-[0_0_60px_rgba(0,0,0,0.5)]" />
              {track && (
                <button type="button" onClick={toggle} className="absolute -bottom-3 -right-3 flex h-12 w-12 items-center justify-center rounded-full bg-accent text-accent-strong shadow-lg hover:bg-accent-strong transition-colors">
                  {status === "loading" ? (
                    <span className="h-5 w-5 animate-spin rounded-full border-2 border-surface border-t-transparent" />
                  ) : playing ? (
                    <Pause className="h-6 w-6 fill-current" />
                  ) : (
                    <Play className="ml-0.5 h-6 w-6 fill-current" />
                  )}
                </button>
              )}
            </div>

            <div className="text-center">
              {track ? (
                <>
                  <div className="text-2xl font-bold text-fg truncate">{track.title}</div>
                  <div className="flex items-center justify-center gap-2 text-fg-dim">
                    <EntityLink route={track.artistRoute}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
                    {track?.source.kind === "catalog" && track.source.provider === "soundcloud" && <SoundcloudAttribution href={track.externalUrl} className="shrink-0" />}
                  </div>
                  <div className="mt-4 flex items-center gap-4">
                    <div className="flex items-center gap-2">
                      <span className="text-xs text-fg">{track.title}</span>
                      <RatingStars trackId={`track:${track.id}`} currentRating={null} size="sm" />
                    </div>
                  </div>
                </>
              ) : (
                <div className="text-2xl font-bold text-fg">Nothing playing</div>
              )}
            </div>
          </div>

          {/* Lyrics panel */}
          <div className="flex-1 max-w-[520px] overflow-y-auto">
            {track ? (
              <LyricsPanel trackId={`track:${track.id}`} currentTime={useProgressStore.getState().positionMs} duration={useProgressStore.getState().durationMs} />
            ) : (
              <div className="flex h-full items-center justify-center text-fg-faint text-sm italic">No lyrics available</div>
            )}
          </div>
        </div>

        {/* Progress bar */}
        <div className="w-full mt-8">
          <div className="flex items-center gap-3 text-xs tabular-nums text-fg-faint mb-2">
            <span className="w-10 text-right">{formatDuration(useProgressStore.getState().positionMs)}</span>
            <span className="w-10">{formatDuration(useProgressStore.getState().durationMs)}</span>
          </div>
          <input
            type="range"
            aria-label="Seek"
            min={0}
            max={Math.max(useProgressStore.getState().durationMs, 1)}
            step={250}
            value={Math.min(useProgressStore.getState().positionMs, useProgressStore.getState().durationMs)}
            disabled={!track || useProgressStore.getState().durationMs <= 0}
            onChange={(e) => usePlayerStore.getState().seek(Number(e.target.value))}
            className="h-1 w-full accent-accent"
          />
        </div>

        {/* Controls */}
        <div className="flex items-center gap-4">
          <ControlButton label="Shuffle" onClick={toggleShuffle} active={shuffle} disabled={!track}>
            <Shuffle className="h-5 w-5" />
          </ControlButton>
          <ControlButton label="Previous" onClick={previous} disabled={!track}>
            <SkipBack className="h-6 w-6" />
          </ControlButton>
          <button type="button" aria-label={playing ? "Pause" : "Play"} onClick={toggle} disabled={!track} className={cn("flex h-16 w-16 items-center justify-center rounded-full transition-all duration-200 disabled:cursor-not-allowed disabled:opacity-40", playing ? "bg-fg text-surface shadow-lg" : "bg-accent text-accent-strong shadow-[0_0_30px_rgba(123,92,255,0.4)]")}>
            {status === "loading" ? (
              <span className="h-5 w-5 animate-spin rounded-full border-2 border-surface border-t-transparent" />
            ) : playing ? (
              <Pause className="h-5 w-5 fill-current" />
            ) : (
              <Play className="ml-0.5 h-5 w-5 fill-current" />
            )}
          </button>
          <ControlButton label="Next" onClick={next} disabled={!track || !hasNext}>
            <SkipForward className="h-6 w-6" />
          </ControlButton>
          <ControlButton label={`Repeat: ${repeat}`} onClick={cycleRepeat} active={repeat !== "off"} disabled={!track}>
            <RepeatIcon className="h-5 w-5" />
          </ControlButton>
        </div>

        {error ? (
          <div role="alert" className="mt-4 max-w-xs truncate text-xs text-danger" title={error}>
            {error}
          </div>
        ) : null}
      </div>
    </div>
  );
}
