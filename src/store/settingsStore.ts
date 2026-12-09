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

export const selectionAccents = [
  { label: "Maple", color: "#C64A3D" },
  { label: "Graphite", color: "#808088" },
  { label: "Silver", color: "#A1A1AA" },
  { label: "Platinum", color: "#CCCCD2" },
  { label: "White", color: "#F5F5F5" },
] as const;

const defaultBackgroundColors: AppPreferences["backgroundColors"] = ["#202020", "#333333", "#474747"];

export function selectionAccent(color: string) {
  return selectionAccents.find((swatch) => swatch.color === color.toUpperCase()) ?? selectionAccents[0];
}

export function themeBackgroundColors(colors: AppPreferences["backgroundColors"]) {
  const palette = colors.join(",").toUpperCase();
  // Resolve previous factory palettes without rewriting a user's saved looks.
  return palette === "#7B5CFF,#C86DD7,#3FA7FF" || palette === "#7B3A30,#72573D,#3F342B"
    ? defaultBackgroundColors
    : colors;
}

const defaults: AppPreferences = {
  accent: selectionAccents[0].color,
  density: "comfortable",
  ambientGlow: true,
  reduceMotion: false,
  glassBlur: 28,
  glassOpacity: 6,
  backgroundMode: "plain",
  backgroundColors: defaultBackgroundColors,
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

