import { ListMusic, Maximize2 } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { EntityLink } from "@/components/library/EntityLink";
import { SoundcloudAttribution } from "@/components/catalog/badges";
import { UNKNOWN_ARTIST } from "@/library/search";
import { currentTrack, usePlayerStore } from "@/store/playerStore";
import { ControlButton, ProgressBar, TransportButtons, VolumeControl } from "@/components/player/TransportControls";
import { TrackActions } from "@/components/player/TrackActions";

export function PlayerBar({ onOpenNowPlaying, onToggleQueue, queueOpen }: {
  onOpenNowPlaying: () => void;
  onToggleQueue: () => void;
  queueOpen: boolean;
}) {
  const track = usePlayerStore(currentTrack);
  const error = usePlayerStore((s) => s.error);

  return (
    <footer className="app-transport" aria-label="Playback controls">
        <div className="transport-track">
          <button type="button" className="transport-open" onClick={onOpenNowPlaying} aria-label="Open Now Playing" title="Open Now Playing">
            <Artwork src={track?.artworkSrc} kind="track" className="transport-cover" />
            <span className="transport-expand" aria-hidden="true"><Maximize2 size={17} /></span>
          </button>
          <div className="transport-track-copy">
            <button type="button" onClick={onOpenNowPlaying} className="transport-title" title={track?.title ?? "Open Now Playing"}>
              {track?.title ?? "Nothing playing"}
            </button>
            {track && (
              <div className="transport-credit">
                <EntityLink route={track.artistRoute}>{track.artistName ?? UNKNOWN_ARTIST}</EntityLink>
                {track.source.kind === "catalog" && track.source.provider === "soundcloud" && (
                  <SoundcloudAttribution href={track.externalUrl} className="shrink-0" />
                )}
              </div>
            )}
          </div>
          {track && <TrackActions track={track} />}
        </div>
        <div className="transport-main">
          <TransportButtons disabled={!track} />
          {error ? (
            <div role="alert" className="transport-error truncate text-center text-danger" title={error}>{error}</div>
          ) : <ProgressBar disabled={!track} />}
        </div>
        <div className="transport-utilities">
          <ControlButton label="Queue" onClick={onToggleQueue} expanded={queueOpen}>
            <ListMusic size={19} aria-hidden="true" />
          </ControlButton>
          <VolumeControl />
          <ControlButton label="Expand Now Playing" onClick={onOpenNowPlaying}>
            <Maximize2 size={18} aria-hidden="true" />
          </ControlButton>
        </div>
      </footer>
  );
}
