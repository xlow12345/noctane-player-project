import { create } from "zustand";
import type { ProviderId } from "@/types/catalog";

export type Route =
  | { page: "home" }
  | { page: "songs" }
  | { page: "artists" }
  | { page: "albums" }
  | { page: "playlists" }
  | { page: "liked" }
  | { page: "library" }
  | { page: "settings" }
  | { page: "search" }
  | { page: "artist"; id: number }
  | { page: "album"; id: number }
  | { page: "playlist"; id: number }
  | { page: "profile"; id: string }
  | { page: "auth" }
  | { page: "inbox" }
  | { page: "catalogArtist"; provider: ProviderId; id: string }
  | { page: "catalogAlbum"; provider: ProviderId; id: string }
  | { page: "genre"; id: string };

export type SectionId = "home" | "search" | "songs" | "artists" | "albums" | "playlists" | "liked" | "library" | "settings" | "profile" | "inbox" | "auth";

/** The sidebar section a route belongs to (detail pages belong to their list). */
export function sectionOf(route: Route): SectionId {
  switch (route.page) {
    case "artist":
    case "catalogArtist":
      return "artists";
    case "album":
    case "catalogAlbum":
      return "albums";
    case "playlist":
      return "playlists";
    case "profile":
      return "profile";
    case "inbox":
      return "inbox";
    case "search":
      return "search";
    case "genre":
      return "home";
    default:
      return route.page;
  }
}

function sameRoute(a: Route, b: Route): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

interface NavigationState {
  history: Route[];
  index: number;
  /** Search text shared by the top bar and the current page. */
  query: string;
  setQuery: (query: string) => void;
  navigate: (route: Route, options?: { keepQuery?: boolean }) => void;
  back: () => void;
  forward: () => void;
}

export const useNavigationStore = create<NavigationState>((set, get) => ({
  history: [{ page: "home" }],
  index: 0,
  query: "",

  setQuery: (query) => set({ query }),

  navigate: (route, options) => {
    const { history, index, query } = get();
    if (sameRoute(history[index], route)) return;
    set({
      history: [...history.slice(0, index + 1), route],
      index: index + 1,
      query: options?.keepQuery ? query : "",
    });
  },

  back: () => set((s) => (s.index > 0 ? { index: s.index - 1, query: "" } : s)),
  forward: () =>
    set((s) => (s.index < s.history.length - 1 ? { index: s.index + 1, query: "" } : s)),
}));

export const useRoute = (): Route => useNavigationStore((s) => s.history[s.index]);

export const navigate = (route: Route) => useNavigationStore.getState().navigate(route);
