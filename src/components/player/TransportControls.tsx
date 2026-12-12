import { Pause, Play, Repeat, Repeat1, Shuffle, SkipBack, SkipForward, Volume2, VolumeX } from "lucide-react";
import type { CSSProperties, ReactNode } from "react";
import { usePlayerStore, useProgressStore } from "@/store/playerStore";
import { formatDuration } from "@/utils/format";

export function ControlButton({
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

export function ProgressBar({ disabled }: { disabled: boolean }) {
  const position = useProgressStore((s) => s.positionMs);
  const duration = useProgressStore((s) => s.durationMs);
  const seek = usePlayerStore.getState().seek;
  return (
    <div className="transport-timeline">
      <span className="text-right">{formatDuration(position)}</span>
      <input
        type="range"
        aria-label="Seek"
        aria-valuetext={`${formatDuration(position)} of ${formatDuration(duration)}`}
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

export function VolumeControl() {
  const volume = usePlayerStore((s) => s.volume);
  const muted = usePlayerStore((s) => s.muted);
  const { setVolume, toggleMute } = usePlayerStore.getState();
  const Icon = muted || volume === 0 ? VolumeX : Volume2;
  return (
    <div className="transport-volume-controls">
      <ControlButton label={muted ? "Unmute" : "Mute"} onClick={toggleMute}>
        <Icon className="h-4 w-4" />
      </ControlButton>
      <input
        type="range"
        aria-label="Volume"
        aria-valuetext={`${muted ? 0 : Math.round(volume * 100)}%`}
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

export function TransportButtons({ disabled }: { disabled: boolean }) {
  const status = usePlayerStore((s) => s.status);
  const repeat = usePlayerStore((s) => s.repeat);
  const shuffle = usePlayerStore((s) => s.shuffle);
  const hasNext = usePlayerStore((s) => s.index < s.queue.length - 1 || s.repeat === "all");
  const { toggle, next, previous, cycleRepeat, toggleShuffle } = usePlayerStore.getState();
  const playing = status === "playing";
  const loading = status === "loading";
  const RepeatIcon = repeat === "one" ? Repeat1 : Repeat;

  return (
    <div className="transport-buttons" role="group" aria-label="Transport">
      <ControlButton label="Shuffle" onClick={toggleShuffle} active={shuffle} disabled={disabled}>
        <Shuffle size={17} aria-hidden="true" />
      </ControlButton>
      <ControlButton label="Previous" onClick={previous} disabled={disabled}>
        <SkipBack size={19} aria-hidden="true" />
      </ControlButton>
      <button
        type="button"
        aria-label={loading ? "Pause while loading" : playing ? "Pause" : "Play"}
        aria-busy={loading || undefined}
        onClick={toggle}
        disabled={disabled}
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
      <ControlButton label="Next" onClick={next} disabled={disabled || !hasNext}>
        <SkipForward size={19} aria-hidden="true" />
      </ControlButton>
      <ControlButton label={`Repeat: ${repeat}`} onClick={cycleRepeat} active={repeat !== "off"} disabled={disabled}>
        <RepeatIcon size={17} aria-hidden="true" />
      </ControlButton>
    </div>
  );
}
