import { Pause, Play, Repeat, Repeat1, Shuffle, SkipBack, SkipForward, Volume2, VolumeX, ListMusic } from "lucide-react";
import { useState, useEffect } from "react";
import { Heart } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { SoundcloudAttribution } from "@/components/catalog/badges";
import { UNKNOWN_ARTIST } from "@/library/search";
import { currentTrack, usePlayerStore, useProgressStore } from "@/store/playerStore";
import { cn } from "@/utils/cn";
import { formatDuration } from "@/utils/format";
import { QueuePanel } from "@/components/queue/QueuePanel";
import { perfLogEvent } from "@/services/perfApi";
import { GlassPanel } from "@/components/ui/GlassPanel";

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
        "flex h-9 w-9 items-center justify-center rounded-xl transition-all duration-200 disabled:cursor-not-allowed disabled:opacity-40",
        active
          ? "bg-accent text-accent-strong shadow-[0_0_20px_rgba(123,92,255,0.25)]"
          : "bg-elevated text-fg-dim hover:bg-white/5 hover:text-fg",
      )}
    >
      {children}
    </button>
  );
}

function ProgressBar({ disabled }: { disabled: boolean }) {
  const position = useProgressStore((s) => s.positionMs);
  const duration = useProgressStore((s) => s.durationMs);
  const seek = usePlayerStore.getState().seek;
  return (
    <div className="flex w-full items-center gap-3 text-xs tabular-nums text-fg-faint">
      <span className="w-10 text-right">{formatDuration(position)}</span>
      <input
        type="range"
        aria-label="Seek"
        min={0}
        max={Math.max(duration, 1)}
        step={250}
        value={Math.min(position, duration)}
        disabled={disabled || duration <= 0}
        onChange={(e) => seek(Number(e.target.value))}
        className="h-1 flex-1 accent-accent"
      />
      <span className="w-10">{formatDuration(duration)}</span>
    </div>
  );
}

function VolumeControl() {
  const volume = usePlayerStore((s) => s.volume);
  const muted = usePlayerStore((s) => s.muted);
  const { setVolume, toggleMute } = usePlayerStore.getState();
  const Icon = muted || volume === 0 ? VolumeX : Volume2;
  return (
    <div className="flex items-center justify-end gap-2 text-fg-dim">
      <ControlButton label={muted ? "Unmute" : "Mute"} onClick={toggleMute}>
        <Icon className="h-4 w-4" />
      </ControlButton>
      <input
        type="range"
        aria-label="Volume"
        min={0}
        max={1}
        step={0.01}
        value={muted ? 0 : volume}
        onChange={(e) => setVolume(Number(e.target.value))}
        className="h-1 w-24 accent-accent"
      />
    </div>
  );
}

export function PlayerBar({ onOpenNowPlaying, home = false }: { onOpenNowPlaying?: () => void; home?: boolean }) {
  const track = usePlayerStore(currentTrack);
  const status = usePlayerStore((s) => s.status);
  const error = usePlayerStore((s) => s.error);
  const repeat = usePlayerStore((s) => s.repeat);
  const shuffle = usePlayerStore((s) => s.shuffle);
  const hasNext = usePlayerStore((s) => s.index < s.queue.length - 1 || s.repeat === "all");
  const { toggle, next, previous, cycleRepeat, toggleShuffle } = usePlayerStore.getState();
  const [queueOpen, setQueueOpen] = useState(false);

  useEffect(() => {
    perfLogEvent(crypto.randomUUID(), null, "queue.panel_visibility", queueOpen ? "open" : "close");
  }, [queueOpen]);

  const handleQueueClick = () => {
    perfLogEvent(crypto.randomUUID(), null, "queue.button_clicked", null);
    setQueueOpen(!queueOpen);
  };

  const playing = status === "playing";
  const RepeatIcon = repeat === "one" ? Repeat1 : Repeat;

  return (
    <>
      <GlassPanel strong className={cn("relative z-10 mx-3 mb-3 h-24 shrink-0 grid grid-cols-[1fr_minmax(0,1.4fr)_1fr] items-center gap-6 border-t border-line px-4 shadow-lg", home && "home-player")}>
          <div className="flex min-w-0 items-center gap-3">
            {onOpenNowPlaying ? (
              <button
                type="button"
                onClick={onOpenNowPlaying}
                aria-label="Open Now Playing"
                className="flex min-w-0 items-center gap-3"
              >
                <Artwork src={track?.artworkSrc} kind="track" className="h-14 w-14 rounded-xl shadow-lg" />
                {track ? (
                  <div className="min-w-0">
                    <div className="truncate font-bold text-fg">{track.title}</div>
                    <div className="flex items-center gap-2 text-xs text-fg-dim">
                      <EntityLink route={track.artistRoute}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
                      {track?.source.kind === "catalog" && track.source.provider === "soundcloud" ? (
                        <SoundcloudAttribution href={track.externalUrl} className="shrink-0" />
                      ) : null}
                    </div>
                  </div>
                ) : (
                  <div className="text-sm text-fg-faint">Nothing playing</div>
                )}
              </button>
            ) : (
              <>
                <Artwork src={track?.artworkSrc} kind="track" className="h-14 w-14 rounded-xl shadow-lg" />
                {track ? (
                  <div className="min-w-0">
                    <div className="truncate font-bold text-fg">{track.title}</div>
                    <div className="flex items-center gap-2 text-xs text-fg-dim">
                      <EntityLink route={track.artistRoute}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
                      {track?.source.kind === "catalog" && track.source.provider === "soundcloud" ? (
                        <SoundcloudAttribution href={track.externalUrl} className="shrink-0" />
                      ) : null}
                    </div>
                  </div>
                ) : (
                  <div className="text-sm text-fg-faint">Nothing playing</div>
                )}
              </>
            )}
            {home && <button type="button" disabled aria-label="Like track" title="Like is unavailable for this playback source" className="home-player-like"><Heart size={20} /></button>}
          </div>

        <div className="flex flex-col items-center gap-1">
          <div className="flex items-center gap-2">
            {!home && <ControlButton label="Shuffle" onClick={toggleShuffle} active={shuffle} disabled={!track}>
              <Shuffle className="h-4 w-4" />
            </ControlButton>}
            <ControlButton label="Previous" onClick={previous} disabled={!track}>
              <SkipBack className="h-5 w-5" />
            </ControlButton>
            <button
              type="button"
              aria-label={playing ? "Pause" : "Play"}
              onClick={toggle}
              disabled={!track}
              className={cn(
                "flex h-10 w-10 items-center justify-center rounded-full transition-all duration-200 disabled:cursor-not-allowed disabled:opacity-40",
                playing
                  ? "bg-fg text-surface shadow-lg"
                  : "bg-accent text-accent-strong shadow-[0_0_20px_rgba(123,92,255,0.3)]",
              )}
            >
              {status === "loading" ? (
                <span className="h-4 w-4 animate-spin rounded-full border-2 border-surface border-t-transparent" />
              ) : playing ? (
                <Pause className="h-4 w-4 fill-current" />
              ) : (
                <Play className="ml-0.5 h-4 w-4 fill-current" />
              )}
            </button>
            <ControlButton label="Next" onClick={next} disabled={!track || !hasNext}>
              <SkipForward className="h-5 w-5" />
            </ControlButton>
            {!home && <ControlButton
              label={`Repeat: ${repeat}`}
              onClick={cycleRepeat}
              active={repeat !== "off"}
              disabled={!track}
            >
              <RepeatIcon className="h-4 w-4" />
            </ControlButton>}
            {!home && <ControlButton label="Queue" onClick={handleQueueClick}>
              <ListMusic className="h-4 w-4" />
            </ControlButton>}
          </div>
          {!home && (error ? (
            <div role="alert" className="max-w-full truncate text-xs text-danger" title={error}>
              {error}
            </div>
          ) : (
            <ProgressBar disabled={!track} />
          ))}
        </div>

        {home ? <div className="home-player-actions">
          <ControlButton label="Shuffle" onClick={toggleShuffle} active={shuffle} disabled={!track}><Shuffle className="h-4 w-4" /></ControlButton>
          <ControlButton label={`Repeat: ${repeat}`} onClick={cycleRepeat} active={repeat !== "off"} disabled={!track}><RepeatIcon className="h-4 w-4" /></ControlButton>
          <ControlButton label="Queue" onClick={handleQueueClick}><ListMusic className="h-4 w-4" /></ControlButton>
          <VolumeControl />
          {onOpenNowPlaying && <ControlButton label="Open Now Playing" onClick={onOpenNowPlaying}><ListMusic className="h-4 w-4" /></ControlButton>}
        </div> : <VolumeControl />}
      </GlassPanel>
      {queueOpen && (
        <div className="fixed inset-0 z-50 bg-black/40 backdrop-blur-sm" onClick={() => setQueueOpen(false)}>
          <div className="lovable-player-queue fixed top-0 right-0 h-full w-[420px] bg-surface border-l border-line flex flex-col shadow-2xl glass-panel">
            <div className="px-4 py-3 flex items-center justify-between border-b border-line bg-surface/80">
              <h2 className="text-sm font-semibold text-fg">Queue</h2>
              <button onClick={() => setQueueOpen(false)} className="text-fg-dim hover:text-fg">
                Close
              </button>
            </div>
            <QueuePanel />
          </div>
        </div>
      )}
    </>
  );
}
