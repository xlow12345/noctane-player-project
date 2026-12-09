import { Pause, Play, Repeat, Repeat1, Shuffle, SkipBack, SkipForward, Volume2, VolumeX, ListMusic } from "lucide-react";
import { useEffect, useState, type CSSProperties, type ReactNode } from "react";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { SoundcloudAttribution } from "@/components/catalog/badges";
import { UNKNOWN_ARTIST } from "@/library/search";
import { currentTrack, usePlayerStore, useProgressStore } from "@/store/playerStore";
import { formatDuration } from "@/utils/format";
import { QueuePanel } from "@/components/queue/QueuePanel";
import { perfLogEvent } from "@/services/perfApi";

function ControlButton({
  label,
  onClick,
  active,
  disabled,
  expanded,
  children,
}: {
  label: string;
  onClick: () => void;
  active?: boolean;
  disabled?: boolean;
  expanded?: boolean;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      data-active={active || expanded || undefined}
      aria-pressed={active}
      aria-expanded={expanded}
      onClick={onClick}
      disabled={disabled}
      className="transport-control"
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
    <div className="transport-timeline">
      <span className="text-right">{formatDuration(position)}</span>
      <input
        type="range"
        aria-label="Seek"
        min={0}
        max={Math.max(duration, 1)}
        step={250}
        value={Math.min(position, duration)}
        disabled={disabled || duration <= 0}
        onChange={(e) => seek(Number(e.target.value))}
        className="transport-slider"
        style={{ "--meter": `${duration > 0 ? Math.min(position / duration, 1) * 100 : 0}%` } as CSSProperties}
      />
      <span>{formatDuration(duration)}</span>
    </div>
  );
}

function VolumeControl() {
  const volume = usePlayerStore((s) => s.volume);
  const muted = usePlayerStore((s) => s.muted);
  const { setVolume, toggleMute } = usePlayerStore.getState();
  const Icon = muted || volume === 0 ? VolumeX : Volume2;
  return (
    <div className="flex min-w-0 items-center gap-1 border-l border-line pl-2">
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
        className="transport-slider transport-volume"
        style={{ "--meter": `${muted ? 0 : volume * 100}%` } as CSSProperties}
      />
    </div>
  );
}

export function PlayerBar({ onOpenNowPlaying }: { onOpenNowPlaying: () => void }) {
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
    setQueueOpen((open) => !open);
  };

  const playing = status === "playing";
  const loading = status === "loading";
  const RepeatIcon = repeat === "one" ? Repeat1 : Repeat;

  return (
    <>
      <footer className="app-transport" aria-label="Playback controls">
        <div className="transport-track">
          <button type="button" className="transport-open" onClick={onOpenNowPlaying} aria-label="Open Now Playing" title="Open Now Playing">
            <Artwork src={track?.artworkSrc} kind="track" className="transport-cover" />
          </button>
          {track ? (
            <div className="min-w-0">
              <button type="button" onClick={onOpenNowPlaying} className="block max-w-full truncate text-left text-sm font-semibold hover:underline" title={track.title}>
                {track.title}
              </button>
              <div className="flex min-w-0 items-center gap-2 text-metadata text-fg-dim">
                <EntityLink route={track.artistRoute}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
                {track.source.kind === "catalog" && track.source.provider === "soundcloud" && (
                  <SoundcloudAttribution href={track.externalUrl} className="shrink-0" />
                )}
              </div>
            </div>
          ) : (
            <button type="button" onClick={onOpenNowPlaying} className="text-left text-sm text-fg-dim hover:text-fg">
              Nothing playing
            </button>
          )}
        </div>

        <div className="transport-main">
          <div className="transport-buttons">
            <ControlButton label="Shuffle" onClick={toggleShuffle} active={shuffle} disabled={!track}>
              <Shuffle size={17} aria-hidden="true" />
            </ControlButton>
            <ControlButton label="Previous" onClick={previous} disabled={!track}>
              <SkipBack size={19} aria-hidden="true" />
            </ControlButton>
            <button
              type="button"
              aria-label={loading ? "Pause while loading" : playing ? "Pause" : "Play"}
              aria-busy={loading || undefined}
              onClick={toggle}
              disabled={!track}
              className="transport-play"
            >
              {loading ? (
                <span className="size-4 animate-spin rounded-full border-2 border-current border-t-transparent" aria-hidden="true" />
              ) : playing ? (
                <Pause size={17} className="fill-current" aria-hidden="true" />
              ) : (
                <Play size={17} className="ml-0.5 fill-current" aria-hidden="true" />
              )}
            </button>
            <ControlButton label="Next" onClick={next} disabled={!track || !hasNext}>
              <SkipForward size={19} aria-hidden="true" />
            </ControlButton>
            <ControlButton label={`Repeat: ${repeat}`} onClick={cycleRepeat} active={repeat !== "off"} disabled={!track}>
              <RepeatIcon size={17} aria-hidden="true" />
            </ControlButton>
          </div>
          {error ? (
            <div role="alert" className="transport-error truncate text-center text-danger" title={error}>{error}</div>
          ) : (
            <ProgressBar disabled={!track} />
          )}
        </div>

        <div className="transport-utilities">
          <ControlButton label="Queue" onClick={handleQueueClick} expanded={queueOpen}>
            <ListMusic size={19} aria-hidden="true" />
          </ControlButton>
          <VolumeControl />
        </div>
      </footer>
      {queueOpen && (
        <div className="fixed inset-0 z-50 bg-scrim" onClick={() => setQueueOpen(false)}>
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
