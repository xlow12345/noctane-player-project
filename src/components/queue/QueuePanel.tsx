import { ArrowDown, ArrowUp, AudioLines, GripVertical, Shuffle, X } from "lucide-react";
import { useEffect } from "react";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { Button } from "@/components/ui/Button";
import { ControlButton, TransportButtons } from "@/components/player/TransportControls";
import { UNKNOWN_ARTIST } from "@/library/search";
import { usePlayerStore } from "@/store/playerStore";
import { PROVIDER_NAMES } from "@/types/catalog";
import { formatDuration } from "@/utils/format";
import { perfLogEvent } from "@/services/perfApi";

export function QueuePanel({ onNavigate, showTransport }: { onNavigate: () => void; showTransport?: boolean }) {
  const queue = usePlayerStore((s) => s.queue);
  const index = usePlayerStore((s) => s.index);
  const autoplay = usePlayerStore((s) => s.autoplay);
  const { setAutoplay, removeTrack, moveTrack, clearUpcoming, playQueue } = usePlayerStore.getState();
  const current = queue[index];
  const shuffle = usePlayerStore((s) => s.shuffle);
  const upcoming = queue.slice(index + 1);
  const occurrences = new Map<string, number>();

  useEffect(() => {
    const next = queue.slice(index + 1);
    const opId = crypto.randomUUID();
    perfLogEvent(opId, null, "queue.panel_render", JSON.stringify({
      index, queue_length: queue.length, current_id: current?.id ?? null,
      upcoming_count: next.length, upcoming_ids: next.map((track) => track.id),
    }));
    perfLogEvent(opId, null, "queue.contents", JSON.stringify({
      index, queue_length: queue.length, current: current ? { id: current.id, title: current.title, artist: current.artistName } : null,
      upcoming_count: next.length, upcoming: next.map((track) => ({ id: track.id, title: track.title, artist: track.artistName })),
    }));
  }, [queue, index, current]);

  return (
    <div className="queue-panel">
      <div className="queue-actions">
        <p>Playing from <strong>{current ? current.source.kind === "local" ? "Your library" : PROVIDER_NAMES[current.source.provider] : "—"}</strong></p>
        <ControlButton label="Shuffle queue" active={shuffle} disabled={!current} onClick={usePlayerStore.getState().toggleShuffle}>
          <Shuffle size={18} aria-hidden="true" />
        </ControlButton>
      </div>
      <div className="queue-content">
        {current && (
          <div className="queue-current" aria-current="true">
            <GripVertical className="queue-grip" size={17} aria-hidden="true" />
            <Artwork src={current.artworkSrc} kind="track" className="queue-cover" />
            <div className="queue-track-copy">
              <div className="queue-track-title" title={current.title}>{current.title}</div>
              <EntityLink route={current.artistRoute} onNavigate={onNavigate} className="queue-track-artist">
                {current.artistName ?? UNKNOWN_ARTIST}
              </EntityLink>
            </div>
            <span className="queue-now"><AudioLines size={22} aria-hidden="true" /><span className="sr-only">Current track</span></span>
          </div>
        )}
        {upcoming.length > 0 ? (
          <ol className="queue-list" aria-label="Up next">
            {upcoming.map((track, i) => {
              const globalIndex = index + 1 + i;
              const occurrence = occurrences.get(track.id) ?? 0;
              occurrences.set(track.id, occurrence + 1);
              return (
                <li
                  key={`${track.id}:${occurrence}`}
                  className="queue-row"
                  draggable
                  onDragStart={(event) => {
                    event.dataTransfer.setData("application/x-noctane-track-index", String(globalIndex));
                    event.dataTransfer.effectAllowed = "move";
                  }}
                  onDragOver={(event) => { event.preventDefault(); event.dataTransfer.dropEffect = "move"; }}
                  onDrop={(event) => {
                    event.preventDefault();
                    const from = event.dataTransfer.getData("application/x-noctane-track-index");
                    if (from && Number(from) !== globalIndex) moveTrack(Number(from), globalIndex);
                  }}
                >
                  <GripVertical className="queue-grip" size={17} aria-hidden="true" />
                  <button type="button" className="queue-track-button" aria-label={`Play ${track.title}`} title={track.title} onClick={() => playQueue(queue, globalIndex)}>
                    <Artwork src={track.artworkSrc} kind="track" className="queue-cover" />
                    <span className="queue-track-copy">
                      <span className="queue-track-title">{track.title}</span>
                      <span className="queue-track-artist">{track.artistName ?? UNKNOWN_ARTIST}</span>
                    </span>
                    {track.durationMs > 0 && <span className="queue-track-time">{formatDuration(track.durationMs)}</span>}
                  </button>
                  <div className="queue-row-actions">
                    <ControlButton label={`Move ${track.title} up`} disabled={i === 0} onClick={() => moveTrack(globalIndex, globalIndex - 1)}><ArrowUp size={14} aria-hidden="true" /></ControlButton>
                    <ControlButton label={`Move ${track.title} down`} disabled={i === upcoming.length - 1} onClick={() => moveTrack(globalIndex, globalIndex + 1)}><ArrowDown size={14} aria-hidden="true" /></ControlButton>
                    <ControlButton label={`Remove ${track.title}`} onClick={() => removeTrack(globalIndex)}><X size={15} aria-hidden="true" /></ControlButton>
                  </div>
                </li>
              );
            })}
          </ol>
        ) : <p className="queue-empty">{current ? "No upcoming tracks." : "Play a track to start the queue."}</p>}
      </div>
      <footer className="queue-footer">
        <Button variant="ghost" onClick={() => setAutoplay(!autoplay)} aria-pressed={autoplay}>
          Autoplay {autoplay ? "on" : "off"}
        </Button>
        <Button variant="ghost" onClick={clearUpcoming} disabled={upcoming.length === 0}>Clear upcoming</Button>
      </footer>
      {showTransport && <div className="queue-transport"><TransportButtons disabled={!current} /></div>}
    </div>
  );
}
