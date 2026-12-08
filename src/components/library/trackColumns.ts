export interface TrackColumns {
  /** Leading number column (track number or playlist position). */
  index?: boolean;
  /** Small cover next to the title. */
  artwork?: boolean;
  artist?: boolean;
  album?: boolean;
  /** With no artist column the artist is shown under the title; set false to hide it. */
  artistSubtitle?: boolean;
}

/** Presets for the three places tracks are listed. */
export const LIBRARY_COLUMNS: TrackColumns = { artwork: true, artist: true, album: true };
export const ALBUM_COLUMNS: TrackColumns = { index: true, artist: true };
export const PLAYLIST_COLUMNS: TrackColumns = { index: true, artwork: true, artist: true, album: true };

export function gridTemplate(c: TrackColumns): string {
  return [
    c.index && "2.5rem",
    "minmax(0,3fr)",
    c.artist && "minmax(0,2fr)",
    c.album && "minmax(0,2fr)",
    "1.5rem",
    "3.5rem",
  ]
    .filter(Boolean)
    .join(" ");
}
