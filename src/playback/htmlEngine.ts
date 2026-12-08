import { catalogApi } from "@/services/catalogApi";
import { errorMessage } from "@/services/libraryApi";
import { assetUrl } from "@/utils/assets";
import type { AudioEngine, EngineHandlers } from "./engine";
import type { PlayerTrack } from "./types";

const VOLUME_KEY = "noctane.volume";

export function readStoredVolume(): number {
  try {
    const raw = localStorage.getItem(VOLUME_KEY);
    const v = Number(raw);
    return raw !== null && Number.isFinite(v) && v >= 0 && v <= 1 ? v : 0.8;
  } catch {
    return 0.8;
  }
}

export function storeVolume(volume: number) {
  try {
    localStorage.setItem(VOLUME_KEY, String(volume));
  } catch {
    /* not remembered */
  }
}

/**
 * The fallback engine, used only when mpv isn't available: the browser audio element.
 * It plays local files and providers whose streams are plain URLs; providers that need a
 * credential header (SoundCloud) refuse here with a clear message.
 */
export class HtmlEngine implements AudioEngine {
  readonly kind = "html" as const;
  private audio = new Audio();
  private handlers: EngineHandlers | null = null;
  /** Identifies the current `play`; stale async work compares against it. */
  private token = 0;
  private retriedToken = -1;
  private loading = false;

  constructor() {
    this.audio.preload = "auto";
    this.audio.volume = readStoredVolume();
  }

  attach(handlers: EngineHandlers): void {
    this.handlers = handlers;
    const a = this.audio;
    a.addEventListener("playing", () => {
      this.loading = false;
      handlers.onStatus("playing");
    });
    a.addEventListener("waiting", () => handlers.onStatus("loading"));
    a.addEventListener("pause", () => !a.ended && !this.loading && handlers.onStatus("paused"));
    a.addEventListener("timeupdate", () => this.progress());
    a.addEventListener("durationchange", () => this.progress());
    a.addEventListener("ended", () => !this.loading && handlers.onEnded());
    a.addEventListener("error", () => this.onMediaError());
  }

  private progress() {
    const d = this.audio.duration;
    this.handlers?.onProgress(this.audio.currentTime * 1000, Number.isFinite(d) ? d * 1000 : 0);
  }

  private onMediaError() {
    if (!this.audio.getAttribute("src")) return;
    // Public file servers occasionally answer 5xx from one storage node; a quick retry
    // usually lands on a healthy one. Retry once per track before reporting a failure.
    if (this.retriedToken !== this.token && this.audio.error?.code !== MediaError.MEDIA_ERR_ABORTED) {
      this.retriedToken = this.token;
      const src = this.audio.currentSrc || this.audio.src;
      const token = this.token;
      setTimeout(() => {
        if (token !== this.token) return;
        this.audio.src = src;
        void this.audio.play().catch(() => {});
      }, 600);
      return;
    }
    const code = this.audio.error?.code;
    const reason =
      code === MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED
        ? "the audio source is unavailable or unsupported"
        : code === MediaError.MEDIA_ERR_NETWORK
          ? "the network connection was lost"
          : this.audio.error?.message || "playback failed";
    this.handlers?.onError(reason);
  }

  async play(track: PlayerTrack, volume: number, _requestStartedAt?: number): Promise<void> {
    const token = ++this.token;
    // Stop the previous track right away, so its `ended` can't advance the new queue.
    this.loading = true;
    this.audio.pause();
    this.audio.volume = volume;
    const src =
      track.source.kind === "local"
        ? assetUrl(track.source.filePath)
        : (await catalogApi.playback(track.source.provider, track.source.providerId)).url;
    if (token !== this.token) return;
    this.audio.src = src;
    try {
      await this.audio.play();
    } catch (e) {
      // A newer request replaced this one: not a failure.
      if (token !== this.token || (e instanceof DOMException && e.name === "AbortError")) return;
      throw new Error(errorMessage(e));
    }
  }

  async pause() {
    this.audio.pause();
  }
  async resume() {
    await this.audio.play().catch(() => {});
  }
  async stop() {
    this.token++;
    this.audio.pause();
    this.audio.removeAttribute("src");
  }
  async seek(positionMs: number) {
    if (Number.isFinite(this.audio.duration)) this.audio.currentTime = Math.max(0, positionMs / 1000);
  }
  async setVolume(volume: number) {
    this.audio.volume = volume;
    this.audio.muted = false;
  }
  async setMuted(muted: boolean) {
    this.audio.muted = muted;
  }
}
