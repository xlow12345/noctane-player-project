import { create } from "zustand";
import type { Track } from "@/types/music";

interface SelectionState {
  selected: Track | null;
  select: (track: Track | null) => void;
}

/** The track the user last clicked. Playback (Milestone 4) will build on this. */
export const useSelectionStore = create<SelectionState>((set) => ({
  selected: null,
  select: (selected) => set({ selected }),
}));
