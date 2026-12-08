import { create } from "zustand";
import { persist } from "zustand/middleware";

export type BackgroundMode = "fluid" | "glow" | "custom" | "plain";
export type AppPreferences = {
  accent: string;
  density: "comfortable" | "compact";
  ambientGlow: boolean;
  reduceMotion: boolean;
  glassBlur: number;
  glassOpacity: number;
  backgroundMode: BackgroundMode;
  backgroundColors: [string, string, string];
  backgroundSpeed: number;
  backgroundBrightness: number;
  filmGrain: number;
  vignette: number;
  saturation: number;
  hueShift: number;
  savedLooks: Array<{ name: string; mode: BackgroundMode; colors: [string, string, string]; brightness: number; speed: number }>;
};

const defaults: AppPreferences = {
  accent: "#A892FF",
  density: "comfortable",
  ambientGlow: true,
  reduceMotion: false,
  glassBlur: 28,
  glassOpacity: 6,
  backgroundMode: "fluid",
  backgroundColors: ["#7B5CFF", "#C86DD7", "#3FA7FF"],
  backgroundSpeed: 50,
  backgroundBrightness: 70,
  filmGrain: 0,
  vignette: 0,
  saturation: 50,
  hueShift: 50,
  savedLooks: [],
};

interface SettingsState extends AppPreferences {
  setPreference: <K extends keyof AppPreferences>(key: K, value: AppPreferences[K]) => void;
  resetPreferences: () => void;
  saveCurrentLook: (name: string) => void;
  applyLook: (index: number) => void;
}

export const useSettingsStore = create<SettingsState>()(persist((set, get) => ({
  ...defaults,
  setPreference: (key, value) => set({ [key]: value } as Pick<SettingsState, typeof key>),
  resetPreferences: () => set(defaults),
  saveCurrentLook: (name) => set((state) => ({
    savedLooks: [...state.savedLooks, {
      name,
      mode: state.backgroundMode,
      colors: [...state.backgroundColors] as [string, string, string],
      brightness: state.backgroundBrightness,
      speed: state.backgroundSpeed,
    }],
  })),
  applyLook: (index) => {
    const look = get().savedLooks[index];
    if (look) set({ backgroundMode: look.mode, backgroundColors: look.colors, backgroundBrightness: look.brightness, backgroundSpeed: look.speed });
  },
}), { name: "noctane.settings", partialize: (state) => {
  const { setPreference: _setPreference, resetPreferences: _resetPreferences, saveCurrentLook: _saveCurrentLook, applyLook: _applyLook, ...preferences } = state;
  return preferences;
} }));

