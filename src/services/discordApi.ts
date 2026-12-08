import { invoke } from "@tauri-apps/api/core";
import type { DiscordSettings } from "@/types/catalog";

type DiscordStatus = "Connected" | "DiscordNotRunning" | "ConnectionFailed" | "Disconnected";

/** Discord Rich Presence commands. */
export const discordApi = {
  /** Get current Discord settings. */
  getSettings: () => invoke<DiscordSettings>("discord_get_settings"),

  /** Save Discord settings. */
  setSettings: (settings: DiscordSettings) =>
    invoke<void>("discord_set_settings", { settings }),

  /** Update Discord presence with activity data. */
  updatePresence: (activity: Record<string, unknown> | null) =>
    invoke<void>("discord_update_presence", { activity }),

  /** Clear Discord presence (disconnect). */
  clearPresence: () => invoke<void>("discord_clear_presence"),

  /** Check if Discord is connected. */
  isConnected: () => invoke<boolean>("discord_is_connected"),

  /** Get detailed Discord connection status. */
  getStatus: () => invoke<DiscordStatus>("discord_status"),
};