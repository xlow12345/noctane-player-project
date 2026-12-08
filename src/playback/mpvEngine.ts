import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { errorMessage } from "@/services/libraryApi";
import { perfLogEvent } from "@/services/perfApi";
import type { AudioEngine, EngineHandlers, EngineStatus } from "./engine";
import type { PlayerTrack } from "./types";

/** Mirrors `PlayerEvent` in src-tauri/src/player/engine.rs. */
type PlayerEvent =
  | { type: "progress"; positionMs: number; durationMs: number; generation: number }
  | { type: "state"; status: EngineStatus; generation: number }
  | { type: "ended"; generation: number }
  | { type: "error"; generation: number; message: string };

/**
 * The native engine: mpv, controlled by the Rust backend. The backend resolves provider
 * streams itself, so this only says *what* to play. Events carry a generation so anything
 * from a track that has since been replaced is ignored.
 */
export class MpvEngine implements AudioEngine {
  readonly kind = "mpv" as const;
  private handlers: EngineHandlers | null = null;
  /** The generation of the track we started; events from other generations are stale. */
  private generation = 0;
  /** Set while `play` is in flight, when the new generation isn't known yet. */
  private starting = false;
  private listening = false;
  /** Metadata for events emitted after Rust accepts play but before invoke returns its generation. */
  private startingMeta: { playbackRequestId: string; provider: string | null; videoId: string | null } | null = null;
  private generationPlaybackRequestId = new Map<number, string>();
  private generationMetaByGeneration = new Map<number, { playbackRequestId: string; provider: string | null; videoId: string | null }>();
  private firstPlayingLoggedForGeneration = new Set<number>();
  private firstProgressLoggedForGeneration = new Set<number>();

  attach(handlers: EngineHandlers): void {
    this.handlers = handlers;
    if (this.listening) return;
    this.listening = true;
    void listen<PlayerEvent>("player://event", (e) => this.onEvent(e.payload));
  }

  private generationMeta(generation: number): { playbackRequestId: string; provider: string | null; videoId: string | null } {
    const known = this.generationMetaByGeneration.get(generation);
    if (known) return known;
    if (this.starting && generation > this.generation && this.startingMeta) return this.startingMeta;
    return (
      {
        playbackRequestId: this.generationPlaybackRequestId.get(generation) ?? crypto.randomUUID(),
        provider: null,
        videoId: null,
      }
    );
  }

  private onEvent(event: PlayerEvent) {
    const h = this.handlers;
    if (!h) return;
    // While `play` is in flight the new generation isn't known yet, but it is always newer
    // than the current one, so only strictly newer events can belong to it.
    const stale = this.starting ? event.generation <= this.generation : event.generation !== this.generation;
    if (stale) return;
    switch (event.type) {
      case "progress": {
        if (!this.firstProgressLoggedForGeneration.has(event.generation)) {
          this.firstProgressLoggedForGeneration.add(event.generation);
          const meta = this.generationMeta(event.generation);
          perfLogEvent(
            meta.playbackRequestId,
            meta.provider,
            "playback.mpv_first_progress",
            `generation=${event.generation} position_ms=${event.positionMs} duration_ms=${event.durationMs}${meta.videoId ? ` video_id=${meta.videoId}` : ""} playback_id=${meta.playbackRequestId}`,
          );
        }
        h.onProgress(event.positionMs, event.durationMs);
        break;
      }
      case "state":
        h.onStatus(event.status);
        if (event.status === "playing" && !this.firstPlayingLoggedForGeneration.has(event.generation)) {
          this.firstPlayingLoggedForGeneration.add(event.generation);
          const meta = this.generationMeta(event.generation);
          perfLogEvent(
            meta.playbackRequestId,
            meta.provider,
            "playback.mpv_first_playing",
            `generation=${event.generation}${meta.videoId ? ` video_id=${meta.videoId}` : ""} playback_id=${meta.playbackRequestId}`,
          );
        }
        break;
      case "ended":
        h.onEnded();
        break;
      case "error":
        h.onError(event.message);
        break;
    }
  }

  async play(track: PlayerTrack, volume: number, requestStartedAt = performance.now()): Promise<void> {
    this.starting = true;
    const playbackRequestId = crypto.randomUUID();
    const provider = track.source.kind === "catalog" ? track.source.provider : null;
    const videoId = track.source.kind === "catalog" && track.source.provider === "youtubemusic" ? track.source.providerId : null;
    const clientToCommandDispatchMs = Math.max(0, Math.round(performance.now() - requestStartedAt));
    this.startingMeta = { playbackRequestId, provider, videoId };
    try {
      const request =
        track.source.kind === "local"
          ? { kind: "local", filePath: track.source.filePath }
          : { kind: "catalog", provider: track.source.provider, providerId: track.source.providerId };
      const generation = await invoke<number>("player_play", {
        request,
        volume,
        playbackRequestId,
        clientToCommandDispatchMs,
      });
      if (this.startingMeta?.playbackRequestId !== playbackRequestId) return;
      this.generation = generation;
      this.generationPlaybackRequestId.set(generation, playbackRequestId);
      this.generationMetaByGeneration.set(generation, {
        playbackRequestId,
        provider: track.source.kind === "catalog" ? track.source.provider : null,
        videoId,
      });
      perfLogEvent(
        playbackRequestId,
        track.source.kind === "catalog" ? track.source.provider : null,
        "playback.command_returned",
        `playback_id=${playbackRequestId} generation=${generation}${videoId ? ` video_id=${videoId}` : ""}`,
      );
    } finally {
      if (this.startingMeta?.playbackRequestId === playbackRequestId) {
        this.starting = false;
        this.startingMeta = null;
      }
    }
  }

  private call(command: string, args?: Record<string, unknown>): Promise<void> {
    return invoke<void>(command, args).catch((e) => {
      throw new Error(errorMessage(e));
    });
  }

  pause = () => this.call("player_pause");
  resume = () => this.call("player_resume");
  stop = () => this.call("player_stop");
  seek = (positionMs: number) => this.call("player_seek", { positionMs: Math.max(0, Math.round(positionMs)) });
  setVolume = (volume: number) => this.call("player_set_volume", { volume });
  setMuted = (muted: boolean) => this.call("player_set_muted", { muted });
}

/** True when the backend found its bundled mpv. */
export async function mpvAvailable(): Promise<boolean> {
  try {
    return await invoke<boolean>("player_available");
  } catch {
    return false;
  }
}
