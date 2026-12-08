import { create } from "zustand";
import {
  errorMessage,
  libraryApi,
  onScanProgress,
  pickMusicFiles,
  pickMusicFolders,
} from "@/services/libraryApi";
import { dedupePaths } from "@/utils/paths";
import type { ScanProgress, ScanReport } from "@/types/music";
import { useLibraryStore } from "./libraryStore";

type Status = "idle" | "running" | "done" | "error";

interface ImportState {
  dialogOpen: boolean;
  status: Status;
  progress: ScanProgress | null;
  report: ScanReport | null;
  error: string | null;
  openDialog: () => void;
  closeDialog: () => void;
  chooseFolders: () => Promise<void>;
  chooseFiles: () => Promise<void>;
}

export const useImportStore = create<ImportState>((set, get) => {
  async function run(paths: string[]) {
    // One import at a time; the backend enforces this too.
    if (get().status === "running") return;
    set({ status: "running", progress: null, report: null, error: null });

    let unlisten: (() => void) | undefined;
    try {
      unlisten = await onScanProgress((progress) => set({ progress }));
      const report = await libraryApi.importPaths(dedupePaths(paths));
      set({ status: "done", report });
      await useLibraryStore.getState().refresh();
    } catch (e) {
      set({ status: "error", error: errorMessage(e) });
    } finally {
      unlisten?.();
    }
  }

  async function choose(picker: () => Promise<string[]>) {
    if (get().status === "running") return;
    try {
      const paths = await picker();
      if (paths.length > 0) await run(paths);
    } catch (e) {
      set({ status: "error", error: errorMessage(e) });
    }
  }

  return {
    dialogOpen: false,
    status: "idle",
    progress: null,
    report: null,
    error: null,

    openDialog: () => set({ dialogOpen: true }),
    closeDialog: () => set({ dialogOpen: false }),
    chooseFolders: () => choose(pickMusicFolders),
    chooseFiles: () => choose(pickMusicFiles),
  };
});
