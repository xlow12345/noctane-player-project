/** Mirrors the Rust models in src-tauri/src/models.rs (camelCase over IPC). */

export interface Track {
  id: number;
  title: string;
  artistId: number | null;
  artistName: string | null;
  albumId: number | null;
  albumTitle: string | null;
  trackNumber: number | null;
  discNumber: number | null;
  durationMs: number;
  year: number | null;
  genre: string | null;
  source: string;
  sourceRef: string;
  filePath: string | null;
  artworkPath: string | null;
  addedAt: number;
  liked: boolean;
}

export interface Artist {
  id: number;
  name: string;
  imagePath: string | null;
  albumCount: number;
  trackCount: number;
}

export interface Album {
  id: number;
  title: string;
  artistId: number | null;
  artistName: string | null;
  year: number | null;
  artworkPath: string | null;
  trackCount: number;
  durationMs: number;
}

export interface Playlist {
  id: number;
  name: string;
  createdAt: number;
  updatedAt: number;
  trackCount: number;
  durationMs: number;
  /** Local file path to playlist cover artwork, when available. */
  artworkPath: string | null;
}

export interface PlaylistEntry {
  entryId: number;
  position: number;
  track: Track;
}

export interface PlaylistDetail extends Playlist {
  entries: PlaylistEntry[];
}

export interface ScanIssue {
  path: string;
  message: string;
}

export interface ScanReport {
  found: number;
  added: number;
  skipped: number;
  failed: ScanIssue[];
  warnings: ScanIssue[];
  durationMs: number;
}

export interface ScanProgress {
  processed: number;
  total: number;
  currentPath: string;
}
