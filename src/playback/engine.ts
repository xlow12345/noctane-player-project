import type { PlayerTrack } from "./types";

export type EngineStatus = "idle" | "loading" | "playing" | "paused";

/** What an audio engine reports back to the player store. */
export interface EngineHandlers {
  /** Real playback position and the real length of what is playing. */
  onProgress: (positionMs: number, durationMs: number) => void;
  onStatus: (status: EngineStatus) => void;
  /** The track reached its natural end. */
  onEnded: () => void;
  onError: (message: string) => void;
}

/**
 * One audio backend. The player store owns the queue; an engine only plays one track at a
 * time. `mpv` is the native engine; `html` is the browser audio element, used only when mpv
 * is unavailable.
 */
export interface AudioEngine {
  readonly kind: "mpv" | "html";
  attach(handlers: EngineHandlers): void;
  /** Starts the track, replacing the current one. Rejects with a readable reason. */
  play(track: PlayerTrack, volume: number, requestStartedAt?: number): Promise<void>;
  pause(): Promise<void>;
  resume(): Promise<void>;
  stop(): Promise<void>;
  seek(positionMs: number): Promise<void>;
  setVolume(volume: number): Promise<void>;
  setMuted(muted: boolean): Promise<void>;
}
