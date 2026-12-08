import { create } from "zustand";
import { catalogApi } from "@/services/catalogApi";
import { errorMessage } from "@/services/libraryApi";
import type { HomeFeed } from "@/types/catalog";

type Status = "idle" | "loading" | "ready" | "error";

interface CatalogState {
  home: HomeFeed | null;
  /** True when the providers could not be reached and saved data is shown. */
  stale: boolean;
  fetchedAt: number | null;
  status: Status;
  error: string | null;
  loadHome: (force?: boolean) => Promise<void>;
}

let token = 0;

/** The online catalog loaded at launch and shared by Home, Songs, Artists and Albums. */
export const useCatalogStore = create<CatalogState>((set, get) => ({
  home: null,
  stale: false,
  fetchedAt: null,
  status: "idle",
  error: null,

  loadHome: async (force = false) => {
    const mine = ++token;
    // Keep showing what we have while refreshing.
    set({ status: get().home ? "ready" : "loading", error: null });
    try {
      const result = await catalogApi.home(force);
      if (mine !== token) return;
      set({ home: result.data, stale: result.stale, fetchedAt: result.fetchedAt, status: "ready", error: null });
    } catch (e) {
      if (mine !== token) return;
      set({ status: get().home ? "ready" : "error", error: errorMessage(e) });
    }
  },
}));
