import { useCallback, useEffect, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, ListMusic, Mic, Pause, Play, Repeat, Repeat1, Shuffle, SkipBack, SkipForward, Volume2, VolumeX, X, Share2, Heart } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { SoundcloudAttribution } from "@/components/catalog/badges";
import { UNKNOWN_ARTIST } from "@/library/search";
import { currentTrack, usePlayerStore, useProgressStore } from "@/store/playerStore";
import { cn } from "@/utils/cn";
import { formatDuration } from "@/utils/format";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { QueuePanel } from "@/components/queue/QueuePanel";
import type { PlayerTrack } from "@/playback/types";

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
        active
          ? "bg-accent text-accent-strong shadow-[0_0_30px_rgba(123,92,255,0.35)]"
          : "bg-white/10 text-fg-dim hover:bg-white/15 hover:text-fg",
      )}
    >
      {children}
    </button>
  );
}

/** Simple canvas visualizer driven by real playback state. */
function Visualizer({ active, className }: { active: boolean; className?: string }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const animRef = useRef<number | null>(null);
  const bars = useRef(new Array(32).fill(0));

  useEffect(() => {
    const el = ref.current;
    if (!el || !active) {
      if (animRef.current) cancelAnimationFrame(animRef.current);
      return;
    }
    const ctx = el.getContext("2d");
    if (!ctx) return;

    const draw = () => {
      const rect = el.getBoundingClientRect();
      el.width = rect.width * window.devicePixelRatio;
      el.height = rect.height * window.devicePixelRatio;
      ctx.save();
      ctx.scale(window.devicePixelRatio, window.devicePixelRatio);
      ctx.clearRect(0, 0, rect.width, rect.height);

      const count = bars.current.length;
      const barW = rect.width / count;
      const now = Date.now();
      const phase = (now % 2000) / 2000;

      for (let i = 0; i < count; i++) {
        const base = Math.sin(phase + i * 0.5) * 0.5 + 0.5;
        const height = base * rect.height * 0.6;
        const x = i * barW + barW * 0.2;
        const grad = ctx.createLinearGradient(0, rect.height, 0, rect.height - height);
        grad.addColorStop(0, "#7B5CFF");
        grad.addColorStop(1, "#C86DD7");
        ctx.fillStyle = grad;
        ctx.fillRect(x, rect.height - height, barW * 0.6, height);
      }
      ctx.restore();
      animRef.current = requestAnimationFrame(draw);
    };
    draw();
    return () => {
      if (animRef.current) cancelAnimationFrame(animRef.current);
    };
  }, [active]);

  return <canvas ref={ref} className="w-full h-full" />;
}

/** Volume slider + mute toggle matching the HTML reference .vl. */
function VolumeControl() {
  const volume = usePlayerStore((s) => s.volume);
  const muted = usePlayerStore((s) => s.muted);
  const { setVolume, toggleMute } = usePlayerStore.getState();
  const Icon = muted || volume === 0 ? VolumeX : Volume2;
  return (
    <div className="flex items-center gap-2 text-fg-dim">
      <button
        type="button"
        onClick={toggleMute}
        aria-label={muted ? "Unmute" : "Mute"}
        className="flex h-8 w-8 items-center justify-center rounded-full bg-white/10 hover:bg-white/15 transition-colors"
      >
        <Icon className="h-4 w-4" />
      </button>
      <input
        type="range"
        aria-label="Volume"
        min={0}
        max={1}
        step={0.01}
        value={muted ? 0 : volume}
        onChange={(e) => setVolume(Number(e.target.value))}
        className="h-1 w-40 accent-accent"
      />
    </div>
  );
}

/** Queue panel rendered as a slide-out overlay from the right. */
function QueueSlideout({ open, onClose }: { open: boolean; onClose: () => void }) {
  if (!open) return null;
  return (
    <>
      <div
        className="fixed inset-0 z-40 bg-black/40 backdrop-blur-sm"
        onClick={onClose}
      />
      <div className="lovable-queue-slideout fixed top-0 right-0 h-full w-[420px] z-50 bg-surface border-l border-line flex flex-col shadow-2xl glass-panel">
        <div className="px-6 py-4 flex items-center justify-between border-b border-line bg-surface/80 shrink-0">
          <h2 className="text-sm font-semibold text-fg">Queue</h2>
          <button
            type="button"
            onClick={onClose}
            className="text-fg-dim hover:text-fg transition-colors"
          >
            <X className="h-5 w-5" />
          </button>
        </div>
        <QueuePanel />
      </div>
    </>
  );
}

export function NowPlayingView({ isOpen = true, onClose }: { isOpen?: boolean; onClose?: () => void }) {
  if (!isOpen) return null;
  const track = usePlayerStore(currentTrack);
  const status = usePlayerStore((s) => s.status);
  const error = usePlayerStore((s) => s.error);
  const repeat = usePlayerStore((s) => s.repeat);
  const shuffle = usePlayerStore((s) => s.shuffle);
  const volume = usePlayerStore((s) => s.volume);
  const muted = usePlayerStore((s) => s.muted);
  const queue = usePlayerStore((s) => s.queue);
  const index = usePlayerStore((s) => s.index);
  const { toggle, next, previous, cycleRepeat, toggleShuffle, seek, setVolume, toggleMute } = usePlayerStore.getState();

  const position = useProgressStore((s) => s.positionMs);
  const duration = useProgressStore((s) => s.durationMs);

  const playing = status === "playing";
  const hasNext = index < queue.length - 1 || repeat === "all";
  const RepeatIcon = repeat === "one" ? Repeat1 : Repeat;
  const [queueOpen, setQueueOpen] = useState(false);
  const [tab, setTab] = useState<"lyrics" | "queue" | "play">("lyrics");

  const handleSeek = useCallback(
    (e: React.ChangeEvent<HTMLInputElement>) => {
      seek(Number(e.target.value));
    },
    [seek],
  );

  const handleVolumeChange = useCallback(
    (e: React.ChangeEvent<HTMLInputElement>) => {
      setVolume(Number(e.target.value));
    },
    [setVolume],
  );

  if (!track) {
    return (
      <div className="fixed inset-0 z-50 bg-black/80 backdrop-blur-[20px] flex flex-col items-center justify-center text-fg-faint">
        <div className="text-center">
          <MusicPlaceholder className="h-16 w-16 text-fg-dim mb-4" />
          <div className="text-xl font-bold text-fg">Nothing playing</div>
          <p className="mt-2 text-sm text-fg-dim">Start playing a track to open Now Playing.</p>
        </div>
      </div>
    );
  }

  return (
    <div className="lovable-now-playing fixed inset-0 z-50 bg-black/90 backdrop-blur-[24px] flex flex-col overflow-hidden">
      {/* Background artwork blur */}
      {track.artworkSrc && (
        <div className="absolute inset-0 -z-10 blur-[100px] opacity-70">
          <img src={track.artworkSrc} className="w-full h-full object-cover" alt="" />
        </div>
      )}

      {/* Header */}
      <div className="h-16 flex items-center justify-between px-8 z-20 shrink-0">
        <button
          type="button"
          onClick={() => onClose?.()}
          aria-label="Close"
          className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-fg hover:bg-white/15 hover:text-fg transition-all duration-200"
        >
          <X className="h-5 w-5" />
        </button>
        <div className="flex items-center gap-3 text-sm text-fg-dim">
          <button
            type="button"
            className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-fg-dim hover:bg-white/15 hover:text-fg transition-all"
            aria-label="Share"
          >
            <Share2 className="h-5 w-5" />
          </button>
          <button
            type="button"
            className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-fg-dim hover:bg-white/15 hover:text-fg transition-all"
            aria-label="Lyrics"
          >
            <Mic className="h-5 w-5" />
          </button>
        </div>
        <button
          type="button"
          onClick={() => setQueueOpen(true)}
          aria-label="Queue"
          className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-fg-dim hover:bg-white/15 hover:text-fg transition-all"
        >
          <ListMusic className="h-5 w-5" />
        </button>
      </div>

      {/* Main content */}
      <div className="flex-1 flex flex-col items-center justify-center p-8 relative z-10 overflow-y-auto">
        <div className="max-w-[880px] w-full flex flex-col items-center gap-8">
          {/* Artwork */}
          <div className="relative group">
            <Visualizer active={playing} className="w-72 h-72 rounded-3xl opacity-30" />
            <div className="absolute inset-0 rounded-3xl overflow-hidden shadow-[0_0_80px_rgba(0,0,0,0.6)]">
              <Artwork src={track.artworkSrc} kind="track" className="h-full w-full object-cover" />
              <div className="absolute inset-0 bg-black/20 group-hover:bg-black/10 transition-all" />
            </div>
            {track && status !== "loading" && (
              <button
                type="button"
                aria-label={playing ? "Pause" : "Play"}
                onClick={toggle}
                disabled={!track}
                className="absolute -bottom-3 -right-3 flex h-14 w-14 items-center justify-center rounded-full bg-accent text-accent-strong shadow-[0_0_40px_rgba(123,92,255,0.4)] hover:bg-accent-strong transition-all"
              >
                {String(status) === "loading" ? (
                  <span className="h-6 w-6 animate-spin rounded-full border-2 border-surface border-t-transparent" />
                ) : playing ? (
                  <Pause className="h-7 w-7 fill-current" />
                ) : (
                  <Play className="ml-0.5 h-7 w-7 fill-current" />
                )}
              </button>
            )}
          </div>

          {/* Track info */}
          <div className="text-center max-w-md">
            <div className="flex items-center justify-center gap-2 text-fg-dim">
              <EntityLink route={track.artistRoute}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
              {track.externalUrl ? (
                <SoundcloudAttribution href={track.externalUrl} className="shrink-0" />
              ) : null}
            </div>
            <h1 className="mt-1 text-3xl font-bold text-fg truncate">{track.title}</h1>
            <div className="mt-2 flex items-center justify-center gap-4 text-xs text-fg-dim">
              <span>{formatDuration(duration)}</span>
            </div>
          </div>

          {/* Mode tabs */}
          <div className="flex gap-1 rounded-xl bg-white/5 border border-white/10 px-1">
            {[
              { id: "lyrics" as const, label: "Lyrics" },
              { id: "queue" as const, label: "Queue" },
              { id: "play" as const, label: "Play" },
            ].map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setTab(t.id)}
                className={cn(
                  "flex h-9 items-center justify-center rounded-lg px-3 text-sm transition-all",
                  tab === t.id
                    ? "bg-accent text-accent-strong shadow-[0_0_20px_rgba(123,92,255,0.25)]"
                    : "text-fg-dim hover:bg-white/10 hover:text-fg",
                )}
              >
                {t.label}
              </button>
            ))}
          </div>

          {/* Tab content */}
          <div className="mt-6 flex-1 w-full max-w-md overflow-y-auto">
            {tab === "lyrics" && (
              <div className="flex h-full items-center justify-center p-4">
                <div className="text-center text-fg-faint text-sm italic">
                  No lyrics available for this track.
                </div>
              </div>
            )}
            {tab === "queue" && (
              <div className="flex h-full flex-col">
                <div className="mb-2 text-xs font-semibold text-fg-faint uppercase tracking-wider px-4">
                  Up Next
                </div>
                <div className="overflow-y-auto">
                  {queue.slice(index + 1).map((t, i) => (
                    <div
                      key={t.id}
                      className="flex items-center gap-3 px-4 py-2 rounded-lg hover:bg-white/5 cursor-pointer transition-colors"
                      onClick={() => {
                        usePlayerStore.getState().playQueue(queue, index + 1 + i);
                      }}
                    >
                      <Artwork src={t.artworkSrc} kind="track" className="h-10 w-10 rounded-lg" />
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-sm text-fg">{t.title}</div>
                        <div className="truncate text-xs text-fg-dim">{t.artistName ?? UNKNOWN_ARTIST}</div>
                      </div>
                      <div className="ml-auto text-xs text-fg-dim">{formatDuration(t.durationMs)}</div>
                    </div>
                  ))}
                  {queue.slice(index + 1).length === 0 && (
                    <div className="px-4 py-8 text-center text-sm text-fg-faint">Queue is empty.</div>
                  )}
                </div>
              </div>
            )}
            {tab === "play" && (
              <div className="flex h-full flex-col items-center justify-center">
                <p className="text-xs text-fg-faint uppercase tracking-wider">Playback controls below</p>
              </div>
            )}
          </div>
        </div>

        {/* Progress bar */}
        <div className="w-full max-w-md mt-8 shrink-0">
          <div className="flex items-center gap-3 text-xs tabular-nums text-fg-faint mb-2">
            <span className="w-10 text-right">{formatDuration(position)}</span>
            <span className="w-10">{formatDuration(duration)}</span>
          </div>
          <input
            type="range"
            aria-label="Seek"
            min={0}
            max={Math.max(duration, 1)}
            step={250}
            value={Math.min(position, duration)}
            disabled={!track || duration <= 0}
            onChange={handleSeek}
            className="h-1 w-full accent-accent cursor-pointer"
          />
        </div>

        {/* Controls */}
        <div className="flex items-center gap-5 mt-6 shrink-0">
          <ControlButton label="Shuffle" onClick={toggleShuffle} active={shuffle} disabled={!track}>
            <Shuffle className="h-5 w-5" />
          </ControlButton>
          <ControlButton label="Previous" onClick={previous} disabled={!track}>
            <SkipBack className="h-6 w-6" />
          </ControlButton>
          <button
            type="button"
            aria-label={playing ? "Pause" : "Play"}
            onClick={toggle}
            disabled={!track}
            className={cn(
              "flex h-18 w-18 items-center justify-center rounded-full transition-all duration-200 disabled:cursor-not-allowed disabled:opacity-40",
              playing
                ? "bg-fg text-surface shadow-lg"
                : "bg-accent text-accent-strong shadow-[0_0_40px_rgba(123,92,255,0.4)]",
            )}
          >
            {String(status) === "loading" ? (
              <span className="h-6 w-6 animate-spin rounded-full border-2 border-surface border-t-transparent" />
            ) : playing ? (
              <Pause className="h-6 w-6 fill-current" />
            ) : (
              <Play className="ml-0.5 h-6 w-6 fill-current" />
            )}
          </button>
          <ControlButton label="Next" onClick={next} disabled={!track || !hasNext}>
            <SkipForward className="h-6 w-6" />
          </ControlButton>
          <ControlButton label={`Repeat: ${repeat}`} onClick={cycleRepeat} active={repeat !== "off"} disabled={!track}>
            <RepeatIcon className="h-5 w-5" />
          </ControlButton>
          <VolumeControl />
        </div>

        {error && (
          <div role="alert" className="mt-4 max-w-xs truncate text-xs text-danger" title={error}>
            {error}
          </div>
        )}
      </div>

      {QueueSlideout({ open: queueOpen, onClose: () => setQueueOpen(false) })}
    </div>
  );
}

function MusicPlaceholder({ className }: { className?: string }) {
  return (
    <div className="flex items-center justify-center h-16 w-16 rounded-full bg-white/5">
      <svg className="h-8 w-8" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
        <path d="M12 3a9 9 0 0 0 9 9v9a9 9 0 0 0-9 9M12 3a9 9 0 0 1-9 9v9a9 9 0 0 1 9-9M12 3v9M12 21v-9M8 13h8" />
      </svg>
    </div>
  );
}
