import { useState } from "react";
import { Droplets, Layers, Palette, Plus, Zap } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { themeBackgroundColors, useSettingsStore, type BackgroundMode } from "@/store/settingsStore";
import { cn } from "@/utils/cn";

const modes: { id: BackgroundMode; icon: typeof Droplets; description: string }[] = [
  { id: "fluid", icon: Droplets, description: "Moving color fields behind the app panels." },
  { id: "glow", icon: Zap, description: "Soft, slower color glow." },
  { id: "custom", icon: Palette, description: "Use your chosen colors." },
  { id: "plain", icon: Layers, description: "A calm dark background with no color effects." },
];

export function BackgroundStudio() {
  const mode = useSettingsStore((s) => s.backgroundMode);
  const colors = useSettingsStore((s) => themeBackgroundColors(s.backgroundColors));
  const brightness = useSettingsStore((s) => s.backgroundBrightness);
  const speed = useSettingsStore((s) => s.backgroundSpeed);
  const filmGrain = useSettingsStore((s) => s.filmGrain);
  const vignette = useSettingsStore((s) => s.vignette);
  const saturation = useSettingsStore((s) => s.saturation);
  const hueShift = useSettingsStore((s) => s.hueShift);
  const savedLooks = useSettingsStore((s) => s.savedLooks);
  const setPreference = useSettingsStore((s) => s.setPreference);
  const saveCurrentLook = useSettingsStore((s) => s.saveCurrentLook);
  const applyLook = useSettingsStore((s) => s.applyLook);
  const [lookName, setLookName] = useState("");

  const updateColor = (index: number, value: string) => {
    const next = [...colors] as [string, string, string];
    next[index] = value;
    setPreference("backgroundColors", next);
  };

  const range = (label: string, value: number, key: "backgroundBrightness" | "backgroundSpeed" | "filmGrain" | "vignette" | "saturation" | "hueShift") => (
    <label className="flex items-center gap-4 border-b border-white/10 py-4 last:border-0">
      <span className="min-w-36 text-sm font-medium">{label}</span>
      <input className="min-w-0 flex-1" type="range" min="0" max="100" value={value} onChange={(event) => setPreference(key, Number(event.target.value))} />
      <span className="w-12 text-right text-xs text-fg-faint">{value}%</span>
    </label>
  );

  return (
    <GlassPanel strong className="space-y-5 p-5">
      <section>
        <h3 className="mb-3 text-sm font-semibold">Background</h3>
        <div className="grid grid-cols-2 gap-3 xl:grid-cols-4">
          {modes.map(({ id, icon: Icon, description }) => (
            <button key={id} type="button" aria-pressed={mode === id} onClick={() => setPreference("backgroundMode", id)} className={cn("rounded-xl border p-3 text-left transition-colors", mode === id ? "border-accent ring-1 ring-accent" : "border-white/10 hover:bg-white/5")}>
              <span className="mb-2 block h-16 rounded-lg" style={{ background: id === "plain" ? "var(--color-app)" : `radial-gradient(circle at 70% 70%, ${colors[2]}, transparent 55%), radial-gradient(circle at 35% 30%, ${colors[0]}, ${colors[1]})` }} />
              <span className="flex items-center gap-2 font-medium"><Icon className="h-4 w-4" />{id[0].toUpperCase() + id.slice(1)}</span>
              <span className="mt-1 block text-xs text-fg-faint">{description}</span>
            </button>
          ))}
        </div>
      </section>
      {mode !== "plain" && <section className="rounded-xl bg-elevated p-4">
        <h3 className="mb-3 text-sm font-semibold">Custom colors</h3>
        <div className="grid grid-cols-3 gap-4">{colors.map((color, index) => <label key={index} className="flex items-center gap-2 text-sm text-fg-dim">Color {index + 1}<input type="color" value={color} onChange={(event) => updateColor(index, event.target.value)} className="h-9 min-w-0 flex-1 cursor-pointer rounded bg-transparent" /></label>)}</div>
      </section>}
      {range("Motion speed", speed, "backgroundSpeed")}
      {range("Brightness", brightness, "backgroundBrightness")}
      <section className="rounded-xl bg-elevated px-4">
        <h3 className="pt-3 text-sm font-semibold">Effects</h3>
        {range("Film grain", filmGrain, "filmGrain")}
        {range("Vignette", vignette, "vignette")}
        {range("Saturation", saturation, "saturation")}
        {range("Hue shift", hueShift, "hueShift")}
      </section>
      <section className="rounded-xl bg-elevated p-4">
        <h3 className="mb-3 text-sm font-semibold">My looks</h3>
        <div className="flex flex-wrap gap-2">{savedLooks.map((look, index) => <button key={`${look.name}-${index}`} type="button" onClick={() => applyLook(index)} className="rounded-lg border border-white/10 px-3 py-2 text-sm hover:bg-white/5">{look.name}</button>)}</div>
        <form className="mt-3 flex gap-2" onSubmit={(event) => { event.preventDefault(); const name = lookName.trim(); if (!name) return; saveCurrentLook(name); setLookName(""); }}>
          <input value={lookName} onChange={(event) => setLookName(event.target.value)} maxLength={32} placeholder="Name this look" className="h-9 min-w-0 flex-1 rounded-lg bg-surface px-3 text-sm" />
          <button type="submit" disabled={!lookName.trim()} className="inline-flex items-center gap-2 rounded-lg bg-accent px-3 text-sm font-medium text-surface disabled:opacity-50"><Plus className="h-4 w-4" />Save this look</button>
        </form>
      </section>
    </GlassPanel>
  );
}
