import { discordApi } from "@/services/discordApi";
import { currentTrack, usePlayerStore, useProgressStore } from "@/store/playerStore";
import { DEFAULT_DISCORD_SETTINGS, type DiscordSettings } from "@/types/catalog";

let settings: DiscordSettings = DEFAULT_DISCORD_SETTINGS;
let connectionStatus: "connected" | "not_running" | "failed" | "disconnected" = "disconnected";
let lastKey = "";
let lastSentAt = 0;

export function setDiscordSettings(next: DiscordSettings) {
  settings = next;
  lastKey = "";
  void syncDiscordPresence(true);
}

export function setConnectionStatus(status: "connected" | "not_running" | "failed" | "disconnected") {
  connectionStatus = status;
}

export function getConnectionStatus() {
  return connectionStatus;
}

function trackIsHidden(track: ReturnType<typeof currentTrack>) {
  if (!track) return false;
  if (settings.hideLocalFiles && track.source.kind === "local") return true;
  if (settings.hideYoutubeMusic && track.source.kind === "catalog" && track.source.provider === "youtubemusic") {
    return true;
  }
  return false;
}

function buildActivity() {
  if (!settings.enabled || settings.displayMode === "disabled") return null;

  const player = usePlayerStore.getState();
  const track = currentTrack(player);
  if (!track || player.status === "idle" || trackIsHidden(track)) return null;

  if (settings.displayMode === "minimal") {
    return {
      details: settings.showStatus ? (player.status === "paused" ? "Paused in Noctane" : "Listening in Noctane") : "Noctane",
      assets: settings.showNoctaneLogo || settings.useNoctaneBranding ? { largeText: "Noctane" } : undefined,
    };
  }

  if (settings.displayMode === "custom_text") {
    return {
      details: settings.customDetails || "Listening in Noctane",
      state: settings.customState || undefined,
      assets: settings.showNoctaneLogo || settings.useNoctaneBranding ? { largeText: "Noctane" } : undefined,
    };
  }

  const details = settings.showTitle ? track.title : "Listening in Noctane";
  const parts: string[] = [];
  if (settings.showArtist && track.artistName) parts.push(track.artistName);
  if (settings.showAlbum && track.albumTitle) parts.push(track.albumTitle);
  const state = parts.join(" • ") || undefined;

  let timestamps: { start: number; end: number } | undefined;
  if (settings.showTimestamps && player.status === "playing") {
    const { positionMs, durationMs } = useProgressStore.getState();
    if (durationMs > 0) {
      const now = Math.floor(Date.now() / 1000);
      const start = now - Math.floor(positionMs / 1000);
      timestamps = { start, end: start + Math.floor(durationMs / 1000) };
    }
  }

  const assets: Record<string, string> = {};
  if (settings.showArtwork && settings.useAlbumArtwork && track.artworkSrc?.startsWith("http")) {
    assets.large_image = track.artworkSrc;
    if (track.albumTitle) assets.large_text = track.albumTitle;
  }
  if (settings.showNoctaneLogo || settings.useNoctaneBranding) {
    if (!assets.large_image) assets.large_image = "noctane";
    assets.large_text = assets.large_text || "Noctane";
  }
  if (settings.showStatus) assets.small_text = player.status === "paused" ? "Paused" : "Playing";

  return {
    details,
    state,
    timestamps,
    assets: Object.keys(assets).length ? assets : undefined,
  };
}

export async function syncDiscordPresence(force = false) {
  const activity = buildActivity();
  const key = JSON.stringify({ enabled: settings.enabled, mode: settings.displayMode, activity });
  const now = Date.now();
  if (!force && key === lastKey && now - lastSentAt < 5000) return;
  if (!force && now - lastSentAt < 1200) return;
  lastKey = key;
  lastSentAt = now;
  try {
    if (!activity) {
      await discordApi.clearPresence();
    } else {
      await discordApi.updatePresence(activity);
    }
  } catch {
    // Presence is best-effort; playback must not fail on Discord IPC issues.
  }
}

export async function refreshConnectionStatus(): Promise<"connected" | "not_running" | "failed" | "disconnected"> {
  try {
    const status = await discordApi.getStatus();
    const mapped = status === "Connected" ? "connected"
      : status === "DiscordNotRunning" ? "not_running"
      : status === "ConnectionFailed" ? "failed"
      : "disconnected";
    connectionStatus = mapped;
    return mapped;
  } catch {
    connectionStatus = "failed";
    return "failed";
  }
}

let started = false;
export function startDiscordPresenceSync() {
  if (started) return;
  started = true;
  usePlayerStore.subscribe(() => void syncDiscordPresence());
  useProgressStore.subscribe(() => void syncDiscordPresence());
}