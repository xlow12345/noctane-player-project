import { create } from "zustand";
import { catalogApi } from "@/services/catalogApi";
import { errorMessage } from "@/services/libraryApi";
import { perfLogEvent } from "@/services/perfApi";
import type { CatalogTrack } from "@/types/catalog";

// Frontend-side dedupe for YTM yt-dlp prefetch intent.
// Backend YtDlpCache remains the source of truth for cache/in-flight deduplication and execution.
// IPC contract preserved: catalog_prefetch_yt_dlp { videoId, requestId, source }.
// Completion accounting limitation (frontend-only): IPC success/failure settles frontend admission;
// it does NOT prove yt-dlp extraction/cache completion (backend resolves asynchronously). A reliable
// extraction-completion signal would require a backend event/command (future phase).

const YT_DLP_PREFETCH_DEDUPE_MS = 1500;

// Hover prefetch is debounced and globally bounded so pointer sweeps do not flood backend.
// Only pre-backend pending hover intents are dropped/cancelled; never in-flight/resolver work.
const HOVER_PREFETCH_DWELL_MS = 150;
const MAX_PENDING_HOVER_PREFETCH = 3; // keep most recently hovered pending intents
const pendingHoverPrefetch = new Map<string, ReturnType<typeof setTimeout>>();

// Proactive visibility warming (no hover). Bounded, deduped, and drop-only for not-yet-dispatched intents.
const VISIBLE_PREFETCH_SETTLE_MS = 120;
const MAX_VISIBLE_PREFETCH_TARGETS = 3;
const MAX_BACKGROUND_WARMING_DISPATCHED = 3; // hover + visible_window dispatched-but-IPC-unsettled (conservative, unchanged)
const MAX_BACKGROUND_PENDING = 24; // bounded progressive background scheduler queue (session-only)

// P1 queue-next Busy retry: bounded exponential backoff so the first upcoming track is not
// abandoned when both prefetch permits are temporarily occupied. yt-dlp extractions take
// seconds, so retries span a window long enough for a permit to be freed.
const P1_BUSY_MAX_RETRIES = 8;
const P1_BUSY_BASE_DELAY_MS = 500;
const P1_BUSY_MAX_DELAY_MS = 8000;

// Queue refill retry: bounded exponential backoff for recommendation failures.
// Keeps autoplay alive when provider/network is temporarily unavailable.
const REFILL_MAX_RETRIES = 5;
const REFILL_BASE_DELAY_MS = 1000;
const REFILL_MAX_DELAY_MS = 30000;

let visiblePrefetchTimer: ReturnType<typeof setTimeout> | null = null;
let desiredVisiblePrefetch: string[] = [];

// Track refill retry state
let refillRetries = 0;
let refillTimer: ReturnType<typeof setTimeout> | null = null;
let refillGeneration = 0;
let refillSeedId: string | null = null;

// Test-only function to reset refill state between tests.
export function __resetRefillStateForTesting(): void {
  refillRetries = 0;
  if (refillTimer) {
    clearTimeout(refillTimer);
    refillTimer = null;
  }
  refillGeneration = 0;
  refillSeedId = null;
  refilling = false;
}

// Cancel any pending refill retry and invalidate its context.
// Returns the new generation number.
function cancelRefillRetry(): number {
  if (refillTimer) {
    clearTimeout(refillTimer);
    refillTimer = null;
  }
  refillGeneration++;
  refillRetries = 0;
  refillSeedId = null;
  // Note: we deliberately do NOT reset `refilling` here.
  // The `refilling` guard belongs to the active refill operation (if any).
  // A stale retry's finally-block will see the generation mismatch and exit early.
  return refillGeneration;
}

// Global scheduler priority (lower number = higher priority). P2/P3/P4 represented for future discovery.
type SchedulerPriority = 0 | 1 | 2 | 3 | 4; // P0 play, P1 queue-next, P2 visible/open page, P3 remaining home, P4 other
type SchedulerState = "pending" | "dispatched" | "dropped";

interface SchedulerItem {
  videoId: string;
  priority: SchedulerPriority;
  source: string;
  enqueueTs: number;
  lastSeenTs: number;
  state: SchedulerState;
  attempts: number;
  requestId: string | null;
  ipcSettled: boolean;
  visibleDesired: boolean; // for obsolete visible-only pending drops
  // P1 Busy retry state
  retryTimer: ReturnType<typeof setTimeout> | null;
  busyRetries: number;
}

const schedulerItems = new Map<string, SchedulerItem>();
const pendingBackground: string[] = []; // bounded, ordered by enqueue; tie-break uses enqueueTs
const dispatchedBackground = new Set<string>(); // hover/visible_window dispatched, IPC-unsettled (bounded)

// Recent intent memory for 1500ms dedupe semantics (high can override recent background).
const recentYtDlpPrefetch = new Map<string, { at: number; priority: "high" | "background"; schedulerPriority: SchedulerPriority }>();

// Remove expired entries (older than dedupe window) to prevent unbounded growth.
function cleanupRecentPrefetch(now: number) {
  for (const [videoId, entry] of recentYtDlpPrefetch) {
    if (now - entry.at >= YT_DLP_PREFETCH_DEDUPE_MS) {
      recentYtDlpPrefetch.delete(videoId);
    }
  }
}

function logPrefetch(event: string, details: string) {
  perfLogEvent(crypto.randomUUID(), "youtubemusic", event, details);
}

function isBackgroundSchedulerPriority(p: SchedulerPriority): boolean {
  return p >= 2;
}

function isTrackIntent(source: string): boolean {
  return source === "hover" || source === "focus";
}

function priorityFromRequest(source: string, priority: "high" | "background"): SchedulerPriority {
  if (priority === "high" || source === "high_priority_play") return 0;
  if (source === "queue_next") return 1;
  if (source === "visible_window" || isTrackIntent(source)) return 2;
  if (source === "home_remaining") return 3;
  if (source === "catalog_discovered") return 4;
  return 4;
}

function schedulerCounts() {
  return {
    pending: pendingBackground.length,
    active_background: dispatchedBackground.size,
  };
}

function logScheduler(event: string, details: string) {
  logPrefetch(event, details);
}

function shouldDedupeIntent(
  videoId: string,
  priority: "high" | "background",
  source: string,
  schedulerPriority: SchedulerPriority,
): boolean {
  const now = Date.now();
  cleanupRecentPrefetch(now);
  const existing = recentYtDlpPrefetch.get(videoId);
  if (existing && now - existing.at < YT_DLP_PREFETCH_DEDUPE_MS) {
    // Explicit Play/high-priority must not be suppressed by recent background.
    if (!(priority === "high" && existing.priority === "background")) {
      perfLogEvent(
        crypto.randomUUID(),
        "youtubemusic",
        "ytm.prefetch_intent_deduped",
        `video_id=${videoId} priority=${priority} source=${source} previous_priority=${existing.priority} scheduler_priority=P${schedulerPriority}`,
      );
      return true;
    }
  }
  return false;
}

function rememberIntent(videoId: string, priority: "high" | "background", schedulerPriority: SchedulerPriority) {
  const now = Date.now();
  cleanupRecentPrefetch(now);
  const intent = { at: now, priority, schedulerPriority };
  recentYtDlpPrefetch.set(videoId, intent);
  return intent;
}

function makeRequestId(): string {
  return typeof crypto !== "undefined" && "randomUUID" in crypto ? crypto.randomUUID() : `${Date.now()}-${Math.random()}`;
}

function removeFromPendingBackground(videoId: string) {
  const idx = pendingBackground.indexOf(videoId);
  if (idx >= 0) pendingBackground.splice(idx, 1);
}

function removeWorkItem(videoId: string) {
  const item = schedulerItems.get(videoId);
  if (item) clearRetryTimer(item);
  removeFromPendingBackground(videoId);
  schedulerItems.delete(videoId);
}

function clearRetryTimer(item: SchedulerItem) {
  if (item.retryTimer) {
    clearTimeout(item.retryTimer);
    item.retryTimer = null;
  }
}

function dispatchItem(item: SchedulerItem, trackBackground: boolean) {
  // Clear any stale retry timer so a retry timer from a previous Busy response
  // cannot cause duplicate dispatches for the same item.
  clearRetryTimer(item);

  const requestId = item.requestId ?? makeRequestId();
  item.requestId = requestId;
  item.state = "dispatched";
  item.ipcSettled = false;
  item.attempts += 1;
  if (trackBackground) dispatchedBackground.add(item.videoId);

  const priorityLabel = item.priority === 0 ? "high" : "background";
  const intent = rememberIntent(item.videoId, priorityLabel, item.priority);
  const counts = schedulerCounts();
  perfLogEvent(
    requestId,
    "youtubemusic",
    "ytm.prefetch_intent",
    `video_id=${item.videoId} request_id=${requestId} source=${item.source} priority=${priorityLabel} admitted=1 scheduler_priority=P${item.priority}`,
  );
  perfLogEvent(
    requestId,
    "youtubemusic",
    "ytm.prefetch_ipc_dispatch",
    `video_id=${item.videoId} request_id=${requestId} source=${item.source}`,
  );
  logScheduler(
    "ytm.scheduler_item_dispatched",
    `video_id=${item.videoId} request_id=${requestId} source=${item.source} priority=P${item.priority} pending=${counts.pending} active_background=${counts.active_background}`,
  );

  const done = () => {
    clearRetryTimer(item);
    item.ipcSettled = true;
    if (trackBackground) {
      dispatchedBackground.delete(item.videoId);
      // Remove from active queue state; recent-intent memory handles 1500ms dedupe semantics.
      schedulerItems.delete(item.videoId);
      drainBackgroundScheduler();
    } else {
      // P0/P1 immediate dispatches are not budget-tracked; clear settled item to allow
      // future intents (e.g. explicit Play override) subject to dedupe semantics.
      if (schedulerItems.get(item.videoId) === item) schedulerItems.delete(item.videoId);
    }
  };
  let retryScheduled = false;
  void catalogApi
    .prefetchYtDlp(item.videoId, requestId, item.source)
    .then((disposition) => {
      perfLogEvent(
        requestId,
        "youtubemusic",
        "ytm.prefetch_ipc_success",
        `video_id=${item.videoId} request_id=${requestId} source=${item.source} disposition=${disposition ?? "unknown"}`,
      );
      // Queue-next work is useful only if it actually gets admitted. Retry with bounded
      // exponential backoff so the first upcoming track is not abandoned when both prefetch
      // permits are temporarily occupied. Explicit Play (P0) is never retried here and never
      // waits on background prefetch capacity.
      if (disposition === "busy" && item.priority === 1 && item.busyRetries < P1_BUSY_MAX_RETRIES) {
        retryScheduled = true;
        item.busyRetries++;
        item.state = "pending";
        item.ipcSettled = true;
        const delay = Math.min(
          P1_BUSY_BASE_DELAY_MS * Math.pow(2, item.busyRetries - 1),
          P1_BUSY_MAX_DELAY_MS,
        );
        item.retryTimer = setTimeout(() => dispatchItem(item, false), delay);
        perfLogEvent(
          requestId,
          "youtubemusic",
          "ytm.prefetch_retry_scheduled",
          `video_id=${item.videoId} request_id=${requestId} source=${item.source} busy_retries=${item.busyRetries} delay_ms=${delay}`,
        );
      }
      if (disposition === "busy" && !retryScheduled && recentYtDlpPrefetch.get(item.videoId) === intent) {
        // A rejected visibility probe must not suppress a later hover or focus.
        recentYtDlpPrefetch.delete(item.videoId);
      }
    })
    .catch((e) => {
      const message = e instanceof Error ? e.message : String(e);
      perfLogEvent(
        requestId,
        "youtubemusic",
        "ytm.prefetch_ipc_failure",
        `video_id=${item.videoId} request_id=${requestId} source=${item.source} error=${message}`,
      );
    })
    .finally(() => {
      if (!retryScheduled) done();
    });
}

function pickNextPendingBackground(): string | null {
  if (pendingBackground.length === 0) return null;
  let bestIdx = -1;
  let best: SchedulerItem | null = null;
  for (let i = 0; i < pendingBackground.length; i++) {
    const item = schedulerItems.get(pendingBackground[i]);
    if (!item || item.state !== "pending") continue;
    if (!best || item.priority < best.priority || (item.priority === best.priority &&
      (isTrackIntent(item.source) !== isTrackIntent(best.source)
        ? isTrackIntent(item.source)
        : item.enqueueTs < best.enqueueTs))) {
      best = item;
      bestIdx = i;
    }
  }
  if (bestIdx < 0 || !best) return null;
  pendingBackground.splice(bestIdx, 1);
  return best.videoId;
}

function drainBackgroundScheduler() {
  // Progressive drain: bounded dispatched-but-IPC-unsettled background work.
  // Lower priorities progress when higher-priority pending work is absent (selection by priority+enqueue).
  while (dispatchedBackground.size < MAX_BACKGROUND_WARMING_DISPATCHED) {
    const nextId = pickNextPendingBackground();
    if (!nextId) return;
    const item = schedulerItems.get(nextId);
    if (!item || item.state !== "pending") continue;
    dispatchItem(item, true);
  }
  const counts = schedulerCounts();
  logScheduler(
    "ytm.scheduler_queue_state",
    `pending=${counts.pending} active_background=${counts.active_background} reason=budget_full_or_idle`,
  );
}

function enqueueBackgroundItem(
  videoId: string,
  schedulerPriority: SchedulerPriority,
  source: string,
): void {
  const now = Date.now();
  const existing = schedulerItems.get(videoId);
  if (existing) {
    existing.lastSeenTs = now;
    if (schedulerPriority < existing.priority) {
      const prev = existing.priority;
      existing.priority = schedulerPriority;
      logScheduler(
        "ytm.scheduler_item_promoted",
        `video_id=${videoId} from=P${prev} to=P${schedulerPriority} source=${source}`,
      );
    }
    if (schedulerPriority <= existing.priority && (isTrackIntent(source) || !isTrackIntent(existing.source))) {
      existing.source = source;
    }
    if (source === "visible_window") existing.visibleDesired = true;
    // If already pending in background queue, keep single item (promotion may improve dispatch order).
    if (existing.state === "pending" && !pendingBackground.includes(videoId) && isBackgroundSchedulerPriority(existing.priority)) {
      if (pendingBackground.length < MAX_BACKGROUND_PENDING) pendingBackground.push(videoId);
    }
    logScheduler(
      "ytm.scheduler_item_deduped",
      `video_id=${videoId} source=${source} priority=P${existing.priority} state=${existing.state}`,
    );
    drainBackgroundScheduler();
    return;
  }

  if (pendingBackground.length >= MAX_BACKGROUND_PENDING) {
    logPrefetch(
      "ytm.prefetch_background_dropped",
      `video_id=${videoId} source=${source} reason=pending_limit`,
    );
    logScheduler(
      "ytm.scheduler_item_dropped",
      `video_id=${videoId} source=${source} priority=P${schedulerPriority} reason=pending_limit`,
    );
    return;
  }

  const item: SchedulerItem = {
    videoId,
    priority: schedulerPriority,
    source,
    enqueueTs: now,
    lastSeenTs: now,
    state: "pending",
    attempts: 0,
    requestId: null,
    ipcSettled: false,
    visibleDesired: source === "visible_window",
    retryTimer: null,
    busyRetries: 0,
  };
  schedulerItems.set(videoId, item);
  pendingBackground.push(videoId);
  const counts = schedulerCounts();
  logScheduler(
    "ytm.scheduler_item_enqueued",
    `video_id=${videoId} source=${source} priority=P${schedulerPriority} pending=${counts.pending} active_background=${counts.active_background}`,
  );
  drainBackgroundScheduler();
}

function dispatchImmediate(videoId: string, schedulerPriority: SchedulerPriority, source: string) {
  const now = Date.now();
  const existing = schedulerItems.get(videoId);
  if (existing) {
    existing.lastSeenTs = now;
    if (schedulerPriority < existing.priority) {
      const prev = existing.priority;
      existing.priority = schedulerPriority;
      logScheduler(
        "ytm.scheduler_item_promoted",
        `video_id=${videoId} from=P${prev} to=P${schedulerPriority} source=${source}`,
      );
    }
    existing.source = source;
    // If already dispatched, avoid duplicate IPC/work except P0 explicit Play must always be allowed through.
    if (existing.state === "dispatched") {
      if (schedulerPriority === 0) {
        logScheduler(
          "ytm.scheduler_item_promoted",
          `video_id=${videoId} from=P${existing.priority} to=P0 source=${source} reason=explicit_play_override`,
        );
        existing.priority = Math.min(existing.priority, schedulerPriority) as SchedulerPriority;
        existing.source = source;
        // P0 explicit Play must reach the backend even if a background dispatch is in flight;
        // the backend dedupes via the in-flight map so no duplicate extraction occurs.
        dispatchItem(existing, false);
        return;
      } else {
        logScheduler(
          "ytm.scheduler_item_deduped",
          `video_id=${videoId} source=${source} priority=P${existing.priority} state=dispatched`,
        );
        return;
      }
    }
    if (existing.state === "pending") removeFromPendingBackground(videoId);
  }

  const item: SchedulerItem = existing ?? {
    videoId,
    priority: schedulerPriority,
    source,
    enqueueTs: now,
    lastSeenTs: now,
    state: "pending",
    attempts: 0,
    requestId: null,
    ipcSettled: false,
    visibleDesired: false,
    retryTimer: null,
    busyRetries: 0,
  };
  if (!existing) schedulerItems.set(videoId, item);
  item.priority = Math.min(item.priority, schedulerPriority) as SchedulerPriority;
  item.source = source;
  // P0/P1 bypass background admission limits and are never queued behind P2-P4.
  // P0 explicit Play must never be suppressed (even if recently dispatched as background).
  logScheduler(
    "ytm.scheduler_item_enqueued",
    `video_id=${videoId} source=${source} priority=P${item.priority} immediate=1 pending=${schedulerCounts().pending} active_background=${schedulerCounts().active_background}`,
  );
  dispatchItem(item, false);
}

function dropObsoleteVisiblePending() {
  const desired = new Set(desiredVisiblePrefetch);
  for (let i = pendingBackground.length - 1; i >= 0; i--) {
    const id = pendingBackground[i];
    const item = schedulerItems.get(id);
    if (!item || item.state !== "pending") continue;
    if (item.source === "visible_window" && !desired.has(id)) {
      pendingBackground.splice(i, 1);
      item.state = "dropped";
      schedulerItems.delete(id);
      logPrefetch("ytm.prefetch_visible_dropped", `video_id=${id} source=visible_window reason=obsolete_pending`);
      logScheduler(
        "ytm.scheduler_item_dropped",
        `video_id=${id} source=visible_window priority=P${item.priority} reason=obsolete_pending`,
      );
    }
  }
}

function syncVisiblePrefetchQueue() {
  // Keep desired visible targets as P2 pending items; drop obsolete pending visibility work.
  dropObsoleteVisiblePending();

  const desired = new Set(desiredVisiblePrefetch);
  for (const id of desiredVisiblePrefetch) {
    const existing = schedulerItems.get(id);
    if (existing) {
      existing.lastSeenTs = Date.now();
      existing.visibleDesired = true;
      if (existing.state === "dropped") existing.state = "pending";
      if (existing.state === "dispatched") continue;
      if (existing.priority > 2) {
        const prev = existing.priority;
        existing.priority = 2;
        logScheduler("ytm.scheduler_item_promoted", `video_id=${id} from=P${prev} to=P2 source=visible_window`);
      }
      if (isBackgroundSchedulerPriority(existing.priority) && !pendingBackground.includes(id)) {
        if (pendingBackground.length < MAX_BACKGROUND_PENDING) pendingBackground.push(id);
      }
      continue;
    }
    // Respect 1500ms dedupe for background re-admission attempts.
    if (shouldDedupeIntent(id, "background", "visible_window", 2)) continue;
    enqueueBackgroundItem(id, 2, "visible_window");
  }

  // Mark non-desired visible items so they don't re-qualify as visibleDesired.
  for (const [id, item] of schedulerItems) {
    if (item.source === "visible_window" && !desired.has(id)) item.visibleDesired = false;
  }
  drainBackgroundScheduler();
}

/** Prefetch a bounded set of currently visible YTM video IDs (virtualized window). No hover required. */
export function prefetchVisibleYtDlpTracks(videoIds: string[]) {
  const seen = new Set<string>();
  const bounded: string[] = [];
  for (const id of videoIds) {
    if (!id || seen.has(id)) continue;
    seen.add(id);
    bounded.push(id);
    if (bounded.length >= MAX_VISIBLE_PREFETCH_TARGETS) break;
  }
  desiredVisiblePrefetch = bounded;
  if (visiblePrefetchTimer) clearTimeout(visiblePrefetchTimer);
  visiblePrefetchTimer = setTimeout(() => {
    visiblePrefetchTimer = null;
    syncVisiblePrefetchQueue();
  }, VISIBLE_PREFETCH_SETTLE_MS);
  return () => {
    if (desiredVisiblePrefetch !== bounded) return;
    if (visiblePrefetchTimer) clearTimeout(visiblePrefetchTimer);
    visiblePrefetchTimer = null;
    desiredVisiblePrefetch = [];
    dropObsoleteVisiblePending();
  };
}

export function requestYtDlpPrefetch(
  videoId: string,
  priority: "high" | "background" = "background",
  source = "unspecified",
) {
  if (!videoId) return;
  const schedulerPriority = priorityFromRequest(source, priority);
  if (shouldDedupeIntent(videoId, priority, source, schedulerPriority)) return;

  // P0: explicit Play bypasses all background admission limits and is never delayed/queued.
  if (schedulerPriority === 0) {
    dispatchImmediate(videoId, 0, source || "high_priority_play");
    return;
  }
  // P1: queue-next retains immediate dispatch behavior (not limited by visibility/hover background budget).
  if (schedulerPriority === 1) {
    dispatchImmediate(videoId, 1, source || "queue_next");
    return;
  }
  // P2/P3/P4: bounded progressive background scheduling (only P2 connected in this phase).
  enqueueBackgroundItem(videoId, schedulerPriority, source);
}

/** Schedule a short dwell, returning a cancellation function for work still waiting to dispatch. */
export function scheduleHoverYtDlpPrefetch(videoId: string, source: "hover" | "focus" = "hover") {
  if (!videoId) return;
  const key = `${source}:${videoId}`;
  // Reset dwell for same target and mark as most recent (Map insertion order).
  const existingTimer = pendingHoverPrefetch.get(key);
  if (existingTimer) {
    clearTimeout(existingTimer);
    pendingHoverPrefetch.delete(key);
  }

  // When full, evict only the least-recent pending entry (not yet sent to backend).
  if (pendingHoverPrefetch.size >= MAX_PENDING_HOVER_PREFETCH) {
    const oldest = pendingHoverPrefetch.keys().next().value as string | undefined;
    if (oldest) {
      const timer = pendingHoverPrefetch.get(oldest);
      if (timer) clearTimeout(timer);
      pendingHoverPrefetch.delete(oldest);
      const [oldSource, oldVideoId] = oldest.split(":");
      logPrefetch("ytm.prefetch_hover_dropped", `video_id=${oldVideoId} source=${oldSource} reason=global_limit`);
    }
  }

  logPrefetch("ytm.prefetch_hover_scheduled", `video_id=${videoId} source=${source} dwell_ms=${HOVER_PREFETCH_DWELL_MS}`);
  let queued: SchedulerItem | undefined;
  const timer = setTimeout(() => {
    pendingHoverPrefetch.delete(key);
    requestYtDlpPrefetch(videoId, "background", source);
    queued = schedulerItems.get(videoId);
  }, HOVER_PREFETCH_DWELL_MS);
  pendingHoverPrefetch.set(key, timer);
  return () => {
    if (pendingHoverPrefetch.get(key) === timer) {
      clearTimeout(timer);
      pendingHoverPrefetch.delete(key);
    }
    if (queued?.state !== "pending" || queued.source !== source || schedulerItems.get(videoId) !== queued) return;
    if (queued.visibleDesired && desiredVisiblePrefetch.includes(videoId)) queued.source = "visible_window";
    else removeWorkItem(videoId);
  };
}

/** Prefetch next 1-2 YouTube Music tracks in queue. Bounded, deduped, and idempotent per position. */
const QUEUE_PREFETCH_AHEAD = 2;
let lastQueuePrefetchKey = "";
export function prefetchUpcomingYtmTracks(queue: PlayerTrack[], index: number) {
  const key = `${index}:${queue.map((t) => t.id).join("|")}`;
  if (key === lastQueuePrefetchKey) return;
  lastQueuePrefetchKey = key;

  let requested = 0;
  for (let offset = 1; offset <= QUEUE_PREFETCH_AHEAD && requested < QUEUE_PREFETCH_AHEAD; offset++) {
    const next = queue[index + offset];
    if (!next) break;
    const source = next.source;
    if (source.kind === "catalog" && source.provider === "youtubemusic") {
      // queue_next bypasses hover scheduling/limits so hover cannot starve it.
      requestYtDlpPrefetch(source.providerId, "background", "queue_next");
      requested++;
    }
  }
}
import type { AudioEngine } from "@/playback/engine";
import { HtmlEngine, readStoredVolume, storeVolume } from "@/playback/htmlEngine";
import { prepareMpv } from "@/playback/mpvEngine";
import type { PlayerTrack } from "@/playback/types";
import { recommendTracks, toPlayerTracks, trackToSeed } from "@/playback/recommendations";

export type PlayerStatus = "idle" | "loading" | "playing" | "paused" | "error";
export type RepeatMode = "off" | "all" | "one";

/** After this many tracks in a row fail, stop skipping ahead and show the error. */
const MAX_AUTO_SKIPS = 3;

/** How many tracks remaining in the queue before we automatically fetch more. */
const AUTOREFILL_THRESHOLD = 3;

/** How many tracks to fetch at a time when auto-refilling. */
const AUTOREFILL_COUNT = 10;

interface PlayerState {
  queue: PlayerTrack[];
  /** The queue in its original order, used to undo shuffle. */
  original: PlayerTrack[];
  index: number;
  status: PlayerStatus;
  error: string | null;
  volume: number;
  muted: boolean;
  repeat: RepeatMode;
  shuffle: boolean;
  /** Whether autoplay is enabled. When on, the queue is automatically extended. */
  autoplay: boolean;
  /** Whether playback has finished (no more tracks and not repeating). */
  finished: boolean;
  /** Which audio engine is in use: mpv (native) or the browser fallback. Null until chosen. */
  engine: "mpv" | "html" | null;
  /** Selects and attaches the playback engine before the first explicit Play request. */
  prepareEngine: () => void;
  playQueue: (tracks: PlayerTrack[], startIndex?: number, options?: { shuffle?: boolean }) => void;
  toggle: () => void;
  next: () => void;
  previous: () => void;
  seek: (ms: number) => void;
  setVolume: (volume: number) => void;
  toggleMute: () => void;
  cycleRepeat: () => void;
  toggleShuffle: () => void;
  setAutoplay: (enabled: boolean) => void;
  addTracks: (tracks: PlayerTrack[], position?: number) => void;
  removeTrack: (index: number) => void;
  moveTrack: (fromIndex: number, toIndex: number) => void;
  clearUpcoming: () => void;
  /** Ensures the queue has enough tracks when autoplay is on. Call from handleEnded. */
  ensureQueueHasTracks: () => Promise<void>;
}

interface Progress {
  positionMs: number;
  /** The real length of what is playing, as reported by the audio engine itself. */
  durationMs: number;
}

/** Playback position lives in its own store so ticking doesn't re-render the queue UI. */
export const useProgressStore = create<Progress>(() => ({ positionMs: 0, durationMs: 0 }));

function shuffled<T>(items: T[]): T[] {
  const a = [...items];
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
  return a;
}

let engine: AudioEngine | null = null;
let enginePromise: Promise<AudioEngine> | null = null;
let loadToken = 0;
let consecutiveFailures = 0;
let skipTimer: ReturnType<typeof setTimeout> | undefined;
/** The last track ended and nothing followed it, so play must start it again. */
let finished = false;
/** Autoplay refill in progress - prevents duplicate refill requests. */
let refilling = false;

/** The provider play being measured, for providers that require every play reported. */
let activePlay: { providerId: string; releaseId: string | null } | null = null;

function beginReport(track: PlayerTrack) {
  const s = track.source;
  activePlay =
    s.kind === "catalog" && s.provider === "massive" ? { providerId: s.providerId, releaseId: s.releaseId ?? null } : null;
}

function finishReport(endReason: "naturalEnd" | "userSkipped" | "other") {
  const play = activePlay;
  activePlay = null;
  if (!play) return;
  const seconds = Math.max(0, Math.round(useProgressStore.getState().positionMs / 1000));
  catalogApi
    .reportPlay("massive", play.providerId, play.releaseId, seconds, endReason)
    .catch((e) => console.warn("Could not report the play to MassiveMusic:", errorMessage(e)));
}

export const usePlayerStore = create<PlayerState>((set, get) => {
  /** Picks mpv when the backend has it, otherwise the browser fallback, and wires its events. */
  function ensureEngine(): Promise<AudioEngine> {
    enginePromise ??= (async () => {
      const chosen: AudioEngine = (await prepareMpv()) ?? new HtmlEngine();
      chosen.attach({
        onProgress: (positionMs, durationMs) => {
          const track = get().queue[get().index];
          useProgressStore.setState({ positionMs, durationMs: durationMs > 0 ? durationMs : (track?.durationMs ?? 0) });
        },
        onStatus: (status) => {
          const current = get().status;
          if (status === "playing") {
            consecutiveFailures = 0;
            set({ status: "playing", error: null });
          } else if (status === "paused" && (current === "playing" || current === "loading")) {
            set({ status: "paused" });
          } else if (status === "loading" && current === "playing") {
            set({ status: "loading" });
          }
        },
        onEnded: handleEnded,
        onError: (message) => {
          const track = get().queue[get().index];
          if (track) fail(track, message);
        },
      });
      await chosen.setVolume(get().volume).catch(() => {});
      engine = chosen;
      set({ engine: chosen.kind });
      return chosen;
    })();
    return enginePromise;
  }

  /** Starts the current queue entry on the engine. */
  async function startCurrent(requestStartedAt = performance.now()) {
    const track = get().queue[get().index];
    if (!track) return;
    const token = ++loadToken;
    clearTimeout(skipTimer);
    // The previous play ends here (before its position is reset below).
    finishReport("userSkipped");
    finished = false;
    set({ status: "loading", error: null });
    useProgressStore.setState({ positionMs: 0, durationMs: track.durationMs });

    try {
      const eng = await ensureEngine();
      if (token !== loadToken) return;

      // Play owns the selected track's extraction so Skip can cancel it. Only prefetch upcoming tracks.
      const playing = eng.play(track, get().volume, requestStartedAt);
      prefetchUpcomingYtmTracks(get().queue, get().index);
      await playing;
      if (token !== loadToken) return;
      if (get().muted) void eng.setMuted(true).catch(() => {});
      beginReport(track);

      const trackProvider = track.source.kind === "catalog" ? track.source.provider : null;
      perfLogEvent(crypto.randomUUID(),
        trackProvider,
        "playback.track_started",
        JSON.stringify({ id: track.id, title: track.title, artist: track.artistName, provider: trackProvider }),
      );

      // If autoplay is on and queue is getting low, start refilling in background.
      const { autoplay, queue, index } = get();
      if (autoplay && queue.length - index - 1 <= AUTOREFILL_THRESHOLD) {
        void get().ensureQueueHasTracks();
      }
    } catch (e) {
      // A newer request replaced this one: not a failure.
      if (token !== loadToken) return;
      fail(track, errorMessage(e));
    }
  }

  function fail(track: PlayerTrack, reason: string) {
    consecutiveFailures++;
    set({ status: "error", error: `Couldn't play "${track.title}": ${reason}` });
    const { index, queue, repeat } = get();
    const hasNext = index < queue.length - 1 || repeat === "all";
    // Skipping ahead only helps when this one track is the problem. A network failure
    // would hit every track, so show it instead of burning through the queue.
    const trackSpecific = !reason.startsWith("Network error") && !reason.includes("network connection");
    if (trackSpecific && hasNext && consecutiveFailures <= MAX_AUTO_SKIPS && repeat !== "one") {
      const token = loadToken;
      skipTimer = setTimeout(() => token === loadToken && get().next(), 1500);
    }
  }

  function advance(): boolean {
    const { index, queue, repeat } = get();
    if (queue.length === 0) return false;
    if (index < queue.length - 1) set({ index: index + 1 });
    else if (repeat === "all") set({ index: 0 });
    else return false;
    void startCurrent();
    return true;
  }

  function handleEnded() {
    finishReport("naturalEnd");
    if (get().repeat === "one") {
      void startCurrent();
    } else if (!advance()) {
      // No more tracks in queue. If autoplay is on, try to extend first.
      const { autoplay } = get();
      if (autoplay) {
        const token = loadToken;
        void get().ensureQueueHasTracks().then(() => {
          if (token !== loadToken) return;
          const { queue, index } = get();
          if (queue.length > index + 1) {
            set({ index: index + 1, finished: false, status: "loading" });
            void startCurrent();
          } else {
            finished = true;
            set({ status: "paused" });
            useProgressStore.setState({ positionMs: 0 });
          }
        });
      } else {
        finished = true;
        set({ status: "paused" });
        useProgressStore.setState({ positionMs: 0 });
      }
    }
  }

  return {
    queue: [],
    original: [],
    index: -1,
    status: "idle",
    error: null,
    volume: readStoredVolume(),
    muted: false,
    repeat: "off",
    shuffle: false,
    autoplay: true,
    finished: false,
    engine: null,
    prepareEngine: () => {
      void ensureEngine().catch((error) => {
        console.warn("Could not prepare the playback engine:", errorMessage(error));
      });
    },

    playQueue: (tracks, startIndex = 0, options) => {
      const requestStartedAt = performance.now();
      // Last line of defence: anything that isn't a local file or a full-length catalog
      // track (e.g. stale data from an older version) never enters the queue.
      const accepted = tracks.filter(
        (t) => t.source.kind === "local" || (t.source.kind === "catalog" && t.source.playback === "full"),
      );
      if (accepted.length === 0) return;
      if (accepted.length !== tracks.length) {
        startIndex = Math.max(0, accepted.findIndex((t) => t.id === tracks[startIndex]?.id));
        tracks = accepted;
      }
      const wantShuffle = options?.shuffle ?? false;
      const start = Math.min(Math.max(startIndex, 0), tracks.length - 1);
      consecutiveFailures = 0;
      // Invalidate any pending refill retry since we're replacing the queue.
      cancelRefillRetry();
      if (wantShuffle) {
        // "Shuffle" starts from a random track.
        const first = Math.floor(Math.random() * tracks.length);
        const rest = shuffled(tracks.filter((_, i) => i !== first));
        set({ original: tracks, queue: [tracks[first], ...rest], index: 0, shuffle: true });
      } else {
        set({ original: tracks, queue: tracks, index: start, shuffle: false });
      }
      const s = get();
      prefetchUpcomingYtmTracks(s.queue, s.index);
      void startCurrent(requestStartedAt);
    },

    toggle: () => {
      const { status, queue, index } = get();
      if (status === "playing" || status === "loading") {
        void engine?.pause().catch(() => {});
        set({ status: "paused" });
      } else if (status === "paused" && !finished) {
        void engine?.resume().catch(() => {});
      } else if (queue[index]) {
        void startCurrent();
      }
    },

    next: () => {
      // Invalidate any pending refill retry since the track is changing.
      cancelRefillRetry();
      if (!advance()) {
        // Nothing left to play. If autoplay is on, try to extend.
        const { autoplay } = get();
        if (autoplay) {
          const token = loadToken;
          void get().ensureQueueHasTracks().then(() => {
            if (token !== loadToken) return;
            const { queue, index } = get();
            if (queue.length > index + 1) {
              set({ index: index + 1, finished: false, status: "loading" });
              void startCurrent();
            } else {
              void engine?.pause().catch(() => {});
              set({ status: "paused" });
            }
          });
        } else {
          void engine?.pause().catch(() => {});
          set({ status: "paused" });
        }
      }
    },

    previous: () => {
      // Invalidate any pending refill retry since the track is changing.
      cancelRefillRetry();
      const { index, queue } = get();
      // Like most players: restart the song unless it has only just begun.
      if (useProgressStore.getState().positionMs > 3000 || index === 0) {
        if (queue[index] && (get().status === "error" || finished)) {
          void startCurrent();
        } else {
          void engine?.seek(0).catch(() => {});
          useProgressStore.setState({ positionMs: 0 });
        }
        return;
      }
      set({ index: index - 1 });
      void startCurrent();
    },

    seek: (ms) => {
      void engine?.seek(ms).catch(() => {});
      useProgressStore.setState({ positionMs: Math.max(0, ms) });
    },

    setVolume: (volume) => {
      storeVolume(volume);
      void engine?.setVolume(volume).catch(() => {});
      void engine?.setMuted(false).catch(() => {});
      set({ volume, muted: false });
    },

    toggleMute: () => {
      const muted = !get().muted;
      void engine?.setMuted(muted).catch(() => {});
      set({ muted });
    },

    cycleRepeat: () => set((s) => ({ repeat: s.repeat === "off" ? "all" : s.repeat === "all" ? "one" : "off" })),

    toggleShuffle: () => {
      const { shuffle, queue, original, index } = get();
      const current = queue[index];
      if (!shuffle) {
        const rest = shuffled(queue.filter((_, i) => i !== index));
        set({ shuffle: true, queue: current ? [current, ...rest] : queue, index: current ? 0 : index });
      } else {
        const at = current ? original.findIndex((t) => t.id === current.id) : -1;
        set({ shuffle: false, queue: original, index: at >= 0 ? at : index });
      }
    },

    setAutoplay: (enabled) => {
      // Invalidate any pending refill retry when autoplay is disabled.
      if (!enabled) {
        cancelRefillRetry();
      }
      set({ autoplay: enabled });
      void catalogApi
        .setProviderSetting("queue.autoplay", enabled ? "1" : "0")
        .catch(() => {});
    },

    /** Add tracks to the queue. If position is given, insert there; otherwise append. */
    addTracks: (tracks, position) => {
      const accepted = tracks.filter(
        (t) => t.source.kind === "local" || (t.source.kind === "catalog" && t.source.playback === "full"),
      );
      // Stage 7 diagnostic: confirm addTracks actually inserts into the queue.
      perfLogEvent(crypto.randomUUID(), null, "queue.addTracks", JSON.stringify({
        requested: tracks.length,
        accepted: accepted.length,
        position: position ?? "append",
        ids: accepted.map((t) => t.id),
      }));
      if (accepted.length === 0) return;
      set((state) => {
        const insertAt = position !== undefined ? Math.min(Math.max(position, 0), state.queue.length) : state.queue.length;
        const newQueue = [...state.queue];
        newQueue.splice(insertAt, 0, ...accepted);
        const newIndex = insertAt <= state.index ? state.index + accepted.length : state.index;
        return { queue: newQueue, index: newIndex };
      });
      const s = get();
      prefetchUpcomingYtmTracks(s.queue, s.index);
    },

    /** Remove the track at the given index from the queue. */
    removeTrack: (index) => {
      const state = get();
      if (index < 0 || index >= state.queue.length) return;
      const removedTrack = state.queue[index];
      const affectsCurrentOrUpcoming = index <= state.index;
      set((state) => {
        if (index < 0 || index >= state.queue.length) return state;
        const newQueue = [...state.queue];
        newQueue.splice(index, 1);
        let newIndex = state.index;
        if (index < state.index) newIndex = state.index - 1;
        else if (index === state.index) newIndex = Math.min(newIndex, newQueue.length - 1);
        return { queue: newQueue, index: newIndex };
      });
      // Invalidate any pending refill retry if the removal affects current/upcoming tracks.
      if (affectsCurrentOrUpcoming) {
        cancelRefillRetry();
      }
      // Clean up any pending scheduler item for the removed track so its retry timer
      // cannot fire and dispatch IPC for a track no longer in the queue.
      if (
        removedTrack &&
        removedTrack.source.kind === "catalog" &&
        removedTrack.source.provider === "youtubemusic"
      ) {
        const item = schedulerItems.get(removedTrack.source.providerId);
        if (item && item.state === "pending") {
          removeWorkItem(removedTrack.source.providerId);
        }
      }
      const s = get();
      prefetchUpcomingYtmTracks(s.queue, s.index);
    },

    /** Move a track from one position to another (drag-and-drop reordering). */
    moveTrack: (fromIndex, toIndex) => {
      const state = get();
      if (fromIndex < 0 || fromIndex >= state.queue.length || toIndex < 0 || toIndex >= state.queue.length) return;
      const affectsCurrentOrUpcoming = fromIndex <= state.index || toIndex <= state.index;
      set((state) => {
        if (fromIndex < 0 || fromIndex >= state.queue.length || toIndex < 0 || toIndex >= state.queue.length) return state;
        const newQueue = [...state.queue];
        const [track] = newQueue.splice(fromIndex, 1);
        newQueue.splice(toIndex, 0, track);
        let newIndex = state.index;
        if (state.index === fromIndex) newIndex = toIndex;
        else if (state.index > fromIndex && state.index <= toIndex) newIndex = state.index - 1;
        else if (state.index < fromIndex && state.index >= toIndex) newIndex = state.index + 1;
        return { queue: newQueue, index: newIndex };
      });
      // Invalidate any pending refill retry if the move affects current/upcoming tracks.
      if (affectsCurrentOrUpcoming) {
        cancelRefillRetry();
      }
      const s = get();
      prefetchUpcomingYtmTracks(s.queue, s.index);
    },

    /** Remove all tracks after the currently playing one. */
    clearUpcoming: () => {
      const state = get();
      const removedTracks = state.queue.slice(state.index + 1);
      set((state) => ({ queue: state.queue.slice(0, state.index + 1) }));
      // Invalidate any pending refill retry since upcoming tracks are cleared.
      cancelRefillRetry();
      // Clean up pending scheduler items for removed upcoming tracks.
      for (const track of removedTracks) {
        if (track.source.kind === "catalog" && track.source.provider === "youtubemusic") {
          const item = schedulerItems.get(track.source.providerId);
          if (item && item.state === "pending") {
            removeWorkItem(track.source.providerId);
          }
        }
      }
      const s = get();
      prefetchUpcomingYtmTracks(s.queue, s.index);
    },

    /** Ensure the queue has enough tracks when autoplay is on. Called when queue runs low. */
    ensureQueueHasTracks: async () => {
      if (refilling) return;
      refilling = true;

      // Capture the current refill generation and seed track ID.
      // If either changes before we complete, this refill attempt is stale.
      const myGeneration = refillGeneration;
      const { queue, index, autoplay } = get();
      if (!autoplay) {
        refilling = false;
        return;
      }
      const remaining = queue.length - index - 1;
      if (remaining > AUTOREFILL_THRESHOLD) {
        refilling = false;
        return;
      }

      const current = queue[index];
      if (!current) {
        refilling = false;
        return;
      }

      // Build exclude set from current queue.
      const exclude = new Set(queue.map((t) => t.id));

      const seed = trackToSeed(current);
      const mySeedId = current.id;
      // Record the seed ID for this refill attempt so retries can validate against it.
      refillSeedId = mySeedId;

      let recommended: CatalogTrack[] = [];
      try {
        recommended = await recommendTracks(seed, { exclude, limit: AUTOREFILL_COUNT });

        // Verify this refill is still current (not invalidated by queue changes).
        if (refillGeneration !== myGeneration || refillSeedId !== mySeedId) {
          return; // Stale refill - queue/seed has changed, don't add tracks.
        }

        // Reset retry counter on success.
        refillRetries = 0;
        if (refillTimer) {
          clearTimeout(refillTimer);
          refillTimer = null;
        }

        // Stage 5/6 diagnostic: how many survived recommendation filtering and
        // how many survived conversion to PlayerTrack objects.
        perfLogEvent(crypto.randomUUID(),
          current.source.kind === "catalog" ? current.source.provider : null,
          "queue.recommend_result", JSON.stringify({
            seed_id: current.id,
            recommended_count: Array.isArray(recommended) ? recommended.length : 0,
            recommended_ids: Array.isArray(recommended) ? recommended.map((t) => t.key) : [],
          }));
        const playerTracks = Array.isArray(recommended) ? toPlayerTracks(recommended) : [];
        perfLogEvent(crypto.randomUUID(),
          current.source.kind === "catalog" ? current.source.provider : null,
          "queue.toPlayerTracks", JSON.stringify({
            recommended_count: Array.isArray(recommended) ? recommended.length : 0,
            player_track_count: playerTracks.length,
            ids: playerTracks.map((t) => t.id),
          }));

        if (playerTracks.length > 0) {
          const { queue } = get();
          const newTotal = queue.length + playerTracks.length;
          set((s) => ({ queue: [...s.queue, ...playerTracks] }));
          const s = get();
          prefetchUpcomingYtmTracks(s.queue, s.index);
          perfLogEvent(crypto.randomUUID(),
            current.source.kind === "catalog" ? current.source.provider : null,
            "queue.extended", JSON.stringify({ added: playerTracks.length, new_total: newTotal, seed_id: current.id }));
        } else {
          // Stage 7 diagnostic: nothing was inserted, so the queue stays empty.
          perfLogEvent(crypto.randomUUID(),
            current.source.kind === "catalog" ? current.source.provider : null,
            "queue.refill_noop", JSON.stringify({ seed_id: current.id, reason: "no_player_tracks" }));
        }
      } catch (error) {
        // Verify this refill is still current before scheduling a retry.
        if (refillGeneration !== myGeneration || refillSeedId !== mySeedId) {
          return; // Stale refill - don't schedule retry for a different context.
        }

        // Recommendation request failed (network/provider error).
        // Log the error and schedule a retry with exponential backoff.
        const message = error instanceof Error ? error.message : String(error);
        perfLogEvent(crypto.randomUUID(),
          current.source.kind === "catalog" ? current.source.provider : null,
          "queue.recommend_error", JSON.stringify({
            seed_id: current.id,
            error: message,
            attempt: refillRetries + 1,
            max_retries: REFILL_MAX_RETRIES,
          }));

        if (refillRetries < REFILL_MAX_RETRIES) {
          refillRetries++;
          const delay = Math.min(
            REFILL_BASE_DELAY_MS * Math.pow(2, refillRetries - 1),
            REFILL_MAX_DELAY_MS,
          );
          // Capture the generation at the time of scheduling this retry.
          const retryGeneration = refillGeneration;
          const retrySeedId = refillSeedId;
          refillTimer = setTimeout(() => {
            refillTimer = null;
            // Verify the retry is still valid before proceeding.
            if (refillGeneration !== retryGeneration || refillSeedId !== retrySeedId) {
              return; // Stale retry - context has been invalidated.
            }
            // Reset refilling guard so the retry can proceed.
            refilling = false;
            // Retry the refill.
            void get().ensureQueueHasTracks();
          }, delay);
          perfLogEvent(crypto.randomUUID(),
            current.source.kind === "catalog" ? current.source.provider : null,
            "queue.refill_retry_scheduled", JSON.stringify({
              seed_id: current.id,
              retry: refillRetries,
              delay_ms: delay,
            }));
          return; // Don't set refilling = false yet, retry will handle it.
} else {
          // Max retries exceeded - give up on this refill attempt.
          perfLogEvent(crypto.randomUUID(),
            current.source.kind === "catalog" ? current.source.provider : null,
            "queue.refill_failed", JSON.stringify({
              seed_id: current.id,
              reason: "max_retries_exceeded",
            }));
          refillRetries = 0;
          // Invalidate this refill context so a fresh call can proceed.
          cancelRefillRetry();
          // Ensure refilling guard is reset since we're giving up on this attempt.
          refilling = false;
        }
      } finally {
      // Only reset refilling if no retry is scheduled AND this is still the current generation.
      if (!refillTimer && refillGeneration === myGeneration) {
        refilling = false;
      }
    }
    },
  };
});

export const currentTrack = (s: PlayerState): PlayerTrack | null => s.queue[s.index] ?? null;
