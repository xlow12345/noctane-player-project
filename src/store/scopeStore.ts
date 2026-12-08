import { create } from "zustand";

export type Scope = "online" | "local";

const KEY = "noctane.scope";

function initial(): Scope {
  try {
    return localStorage.getItem(KEY) === "local" ? "local" : "online";
  } catch {
    return "online";
  }
}

interface ScopeState {
  /** Whether Songs/Artists/Albums show the online catalog or the imported library. */
  scope: Scope;
  setScope: (scope: Scope) => void;
}

export const useScopeStore = create<ScopeState>((set) => ({
  scope: initial(),
  setScope: (scope) => {
    try {
      localStorage.setItem(KEY, scope);
    } catch {
      /* private mode: the choice just isn't remembered */
    }
    set({ scope });
  },
}));
