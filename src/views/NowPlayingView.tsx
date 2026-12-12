import { useEffect, useRef } from "react";
import { ArrowDownRight, ListMusic, Music2 } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { SoundcloudAttribution } from "@/components/catalog/badges";
import { UNKNOWN_ARTIST } from "@/library/search";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import { ControlButton, ProgressBar, TransportButtons, VolumeControl } from "@/components/player/TransportControls";
import { TrackActions } from "@/components/player/TrackActions";

export function NowPlayingView({ onClose, onToggleQueue, queueOpen }: {
  onClose: () => void;
  onToggleQueue: () => void;
  queueOpen: boolean;
}) {
  const track = usePlayerStore(currentTrack);
  const upcoming = usePlayerStore((state) => state.queue[state.index + 1]);
  const error = usePlayerStore((s) => s.error);
  const backRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    backRef.current?.focus({ preventScroll: true });
    return () => document.querySelector<HTMLElement>(".transport-open")?.focus({ preventScroll: true });
  }, []);

  const format = track?.source.kind === "local"
    ? track.source.filePath.match(/\.(mp3|flac|wav|m4a|ogg|opus|aac|aiff|alac)$/i)?.[1].toUpperCase()
    : null;

  return (
    <section className="now-playing-view" aria-labelledby="now-playing-heading"
      onKeyDown={(event) => {
        if (event.key === "Escape" && !event.defaultPrevented) onClose();
      }}>
      <div className="now-playing-stage">
        <div className="now-playing-header">
          <div>
            <ControlButton label="Queue" expanded={queueOpen} onClick={onToggleQueue}><ListMusic size={19} aria-hidden="true" /></ControlButton>
            <button type="button" className="transport-control" ref={backRef} onClick={onClose} aria-label="Back to browsing" title="Back to browsing">
              <ArrowDownRight size={19} aria-hidden="true" />
            </button>
          </div>
        </div>
        {track ? (
          <>
            <div className="now-playing-feature">
              <div className="now-playing-artwork">
                <Artwork src={track.artworkSrc} kind="track" className="now-playing-cover" />
              </div>
              <div className="now-playing-info">
                <h1 id="now-playing-heading" className="now-playing-label">Now Playing</h1>
                <h2>{track.title}</h2>
                <div className="now-playing-credit">
                  <EntityLink route={track.artistRoute} onNavigate={onClose}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
                  {track.source.kind === "catalog" && track.source.provider === "soundcloud" && (
                    <SoundcloudAttribution href={track.externalUrl} className="shrink-0" />
                  )}
                </div>
                {(track.albumTitle || track.year) && (
                  <div className="now-playing-album">
                    {track.albumTitle && <EntityLink route={track.albumRoute} onNavigate={onClose}>{track.albumTitle}</EntityLink>}
                    {track.albumTitle && track.year && <span aria-hidden="true">·</span>}
                    {track.year && <span>{track.year}</span>}
                  </div>
                )}
                {(track.explicit || format) && (
                  <div className="now-playing-metadata">
                    {track.explicit && <span title="Explicit" aria-label="Explicit">E</span>}
                    {format && <span>{format}</span>}
                  </div>
                )}
                <TrackActions track={track} />
              </div>
            </div>
            <div className="now-playing-console">
              <ProgressBar disabled={false} />
              <TransportButtons disabled={false} />
              <div className="now-playing-utilities">
                <VolumeControl />
                {upcoming && !queueOpen && (
                  <button type="button" className="now-playing-upcoming" onClick={onToggleQueue}
                    aria-label={`Up next, ${upcoming.title}`} title={`Up next in queue: ${upcoming.title}`}>
                    <span>Up next</span>
                    <span>{upcoming.title}</span>
                  </button>
                )}
              </div>
              {error && <p className="now-playing-error" role="alert">{error}</p>}
            </div>
          </>
        ) : (
          <div className="now-playing-empty">
            <span><Music2 size={26} aria-hidden="true" /></span>
            <h1 id="now-playing-heading">Nothing playing</h1>
            <p>Play a track to see it here.</p>
          </div>
        )}
      </div>
    </section>
  );
}
