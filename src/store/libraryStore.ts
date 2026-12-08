import { create } from "zustand";
import { errorMessage, libraryApi } from "@/services/libraryApi";
import type { Album, Artist, Playlist, Track } from "@/types/music";

type Status = "idle" | "loading" | "ready" | "error";

interface LibraryState {
  tracks: Track[];
  artists: Artist[];
  albums: Album[];
  playlists: Playlist[];
  likedTracks: Track[];
  status: Status;
  error: string | null;
  /** Bumped after every successful refresh so detail views can refetch. */
  revision: number;
  refresh: () => Promise<void>;
}

let refreshToken = 0;

export const useLibraryStore = create<LibraryState>((set) => ({
  tracks: [],
  artists: [],
  albums: [],
  playlists: [],
  likedTracks: [],
  status: "idle",
  error: null,
  revision: 0,

  refresh: async () => {
    const token = ++refreshToken;
    set((s) => ({ status: s.status === "ready" ? "ready" : "loading", error: null }));
    try {
      const [tracks, artists, albums, playlists, likedTracks] = await Promise.all([
        libraryApi.getTracks(),
        libraryApi.getArtists(),
        libraryApi.getAlbums(),
        libraryApi.getPlaylists(),
        libraryApi.getLikedTracks(),
      ]);
      if (token !== refreshToken) return;
      set((s) => ({
        tracks,
        artists,
        albums,
        playlists,
        likedTracks,
        status: "ready",
        error: null,
        revision: s.revision + 1,
      }));
    } catch (e) {
      if (token !== refreshToken) return;
      set({ status: "error", error: errorMessage(e) });
    }
  },
}));
