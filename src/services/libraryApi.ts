import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import type {
  Album,
  Artist,
  PlaylistDetail,
  Playlist,
  ScanProgress,
  ScanReport,
  Track,
} from "@/types/music";

/** Backend errors arrive as plain strings; normalize anything else. */
export function errorMessage(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : "Unknown error";
}

export const libraryApi = {
  getTracks: () => invoke<Track[]>("get_tracks"),
  getTracksByArtist: (artistId: number) => invoke<Track[]>("get_tracks_by_artist", { artistId }),
  getTracksByAlbum: (albumId: number) => invoke<Track[]>("get_tracks_by_album", { albumId }),
  getLikedTracks: () => invoke<Track[]>("get_liked_tracks"),
  searchTracks: (query: string, limit?: number) =>
    invoke<Track[]>("search_tracks", { query, limit }),

  getArtists: () => invoke<Artist[]>("get_artists"),
  getArtist: (artistId: number) => invoke<Artist>("get_artist", { artistId }),

  getAlbums: () => invoke<Album[]>("get_albums"),
  getAlbumsByArtist: (artistId: number) => invoke<Album[]>("get_albums_by_artist", { artistId }),
  getAlbum: (albumId: number) => invoke<Album>("get_album", { albumId }),

  getPlaylists: () => invoke<Playlist[]>("get_playlists"),
  getPlaylist: (playlistId: number) => invoke<PlaylistDetail>("get_playlist", { playlistId }),

  /** Imports files and/or folders. Rejects with a message string on failure. */
  importPaths: (paths: string[]) => invoke<ScanReport>("import_paths", { paths }),
};

/** Opens the native folder picker. Returns [] if the user cancels. */
export async function pickMusicFolders(): Promise<string[]> {
  const selected = await open({ directory: true, multiple: true, title: "Select music folders" });
  return selected ?? [];
}

/** Opens the native file picker restricted to supported audio formats. */
export async function pickMusicFiles(): Promise<string[]> {
  const selected = await open({
    multiple: true,
    title: "Select music files",
    filters: [
      { name: "Audio", extensions: ["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus"] },
    ],
  });
  return selected ?? [];
}

export function onScanProgress(handler: (p: ScanProgress) => void): Promise<UnlistenFn> {
  return listen<ScanProgress>("library://scan-progress", (e) => handler(e.payload));
}
