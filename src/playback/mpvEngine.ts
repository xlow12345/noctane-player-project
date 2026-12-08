import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { errorMessage } from "@/services/libraryApi";
import { perfLogEvent } from "@/services/perfApi";
import type { AudioEngine, EngineHandlers, EngineStatus } from "./engine";
import type { PlayerTrack } from "./types";

/** Mirrors `PlayerEvent` in src-tauri/src/player/engine.rs. */
type PlayerEvent = { playbackRequestId: string | null; generation: number } & (
  | { type: "progress"; positionMs: number; durationMs: number }
  | { type: "state"; status: EngineStatus }
  | { type: "ended" }
  | { type: "error"; message: string }
);

/**
 * The native engine: mpv, controlled by the Rust backend. The backend resolves provider
 * streams itself, so this only says *what* to play. Events carry a generation so anything
 * from a track that has since been replaced is ignored.
 */
export class MpvEngine implements AudioEngine {
  readonly kind = "mpv" as const;
  private handlers: EngineHandlers | null = null;
  private listening = false;
  private sequence = 0;
  private playback: {
    playbackRequestId: string;
    provider: string | null;
    videoId: string | null;
    generation: number | null;
    loggedProgress: boolean;
    loggedPlaying: boolean;
  } | null = null;

  constructor(private readonly clientId: number) {}

  private nextSelection() {
    return { clientId: this.clientId, sequence: ++this.sequence };
  }

  attach(handlers: EngineHandlers): void {
    this.handlers = handlers;
    if (this.listening) return;
    this.listening = true;
    void listen<PlayerEvent>("player://event", (e) => this.onEvent(e.payload));
  }

  private onEvent(event: PlayerEvent) {
    const h = this.handlers;
    const play = this.playback;
    if (!h || !play || event.playbackRequestId !== play.playbackRequestId) return;
    if (play.generation !== null && event.generation !== play.generation) return;
    switch (event.type) {
      case "progress": {
        if (!play.loggedProgress) {
          play.loggedProgress = true;
          perfLogEvent(
            play.playbackRequestId,
            play.provider,
            "playback.mpv_first_progress",
            `generation=${event.generation} position_ms=${event.positionMs} duration_ms=${event.durationMs}${play.videoId ? ` video_id=${play.videoId}` : ""} playback_id=${play.playbackRequestId}`,
          );
        }
        h.onProgress(event.positionMs, event.durationMs);
        break;
      }
      case "state":
        h.onStatus(event.status);
        if (event.status === "playing" && !play.loggedPlaying) {
          play.loggedPlaying = true;
          perfLogEvent(
            play.playbackRequestId,
            play.provider,
            "playback.mpv_first_playing",
            `generation=${event.generation}${play.videoId ? ` video_id=${play.videoId}` : ""} playback_id=${play.playbackRequestId}`,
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
    const playbackRequestId = crypto.randomUUID();
    const provider = track.source.kind === "catalog" ? track.source.provider : null;
    const videoId = track.source.kind === "catalog" && track.source.provider === "youtubemusic" ? track.source.providerId : null;
    const clientToCommandDispatchMs = Math.max(0, Math.round(performance.now() - requestStartedAt));
    const play = { playbackRequestId, provider, videoId, generation: null as number | null, loggedProgress: false, loggedPlaying: false };
    this.playback = play;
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
        selectionOrder: this.nextSelection(),
      });
      if (this.playback !== play) return;
      play.generation = generation;
      perfLogEvent(
        playbackRequestId,
        track.source.kind === "catalog" ? track.source.provider : null,
        "playback.command_returned",
        `playback_id=${playbackRequestId} generation=${generation}${videoId ? ` video_id=${videoId}` : ""}`,
      );
    } catch (error) {
      if (this.playback === play) this.playback = null;
      throw error;
    }
  }

  private call(command: string, args?: Record<string, unknown>): Promise<void> {
    return invoke<void>(command, args).catch((e) => {
      throw new Error(errorMessage(e));
    });
  }

  pause = () => this.call("player_pause");
  resume = () => this.call("player_resume");
  stop = () => {
    this.playback = null;
    return this.call("player_stop", { selectionOrder: this.nextSelection() });
  };
  seek = (positionMs: number) => this.call("player_seek", { positionMs: Math.max(0, Math.round(positionMs)) });
  setVolume = (volume: number) => this.call("player_set_volume", { volume });
  setMuted = (muted: boolean) => this.call("player_set_muted", { muted });
}

/** Prepares the native backend and gets a new playback client ID after a WebView reload. */
export async function prepareMpv(): Promise<MpvEngine | null> {
  try {
    const clientId = await invoke<number | null>("player_prepare");
    return clientId == null ? null : new MpvEngine(clientId);
  } catch {
    return null;
  }
}
