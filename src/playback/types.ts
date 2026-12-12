import type { Route } from "@/store/navigationStore";
import type { PlaybackKind, ProviderId } from "@/types/catalog";

/** Where a track's audio comes from. Everything the player needs to start it. */
export type PlayerSource =
  | { kind: "local"; filePath: string }
  | {
      kind: "catalog";
      provider: ProviderId;
      providerId: string;
      playback: Exclude<PlaybackKind, "none">;
      /** Needed to report plays to providers that require it (MassiveMusic). */
      releaseId?: string | null;
    };

/** A track in the playback queue, independent of where it came from. */
export interface PlayerTrack {
  /** Unique: "local:<id>" or "<provider>:<id>". */
  id: string;
  title: string;
  artistName: string | null;
  albumTitle: string | null;
  year?: string | number | null;
  explicit?: boolean;
  /** Ready-to-use image URL (local artwork already converted). */
  artworkSrc: string | null;
  durationMs: number;
  source: PlayerSource;
  artistRoute: Route | null;
  albumRoute: Route | null;
  /** The work's page at its provider (SoundCloud requires a link back). */
  externalUrl?: string | null;
}
