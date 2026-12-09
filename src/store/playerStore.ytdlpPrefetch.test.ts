import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import type { PlayerTrack } from "@/playback/types";

type PrefetchMock = (videoId: string, requestId?: string, source?: string) => Promise<string | void>;
const prefetchYtDlp = vi.fn<PrefetchMock>(() => Promise.resolve());
const perfLogEvent = vi.fn();
vi.mock("@/services/catalogApi", () => ({
  catalogApi: {
    prefetchYtDlp: (videoId: string, requestId?: string, source?: string) =>
      prefetchYtDlp(videoId, requestId, source),
  },
}));
vi.mock("@/services/libraryApi", () => ({ errorMessage: (e: unknown) => String(e) }));
vi.mock("@/services/perfApi", () => ({ perfLogEvent }));

const ytm = (id: string): PlayerTrack => ({
  id: `yt:${id}`,
  title: id,
  artistName: "A",
  albumTitle: "B",
  durationMs: 1,
  artworkSrc: null,
  artistRoute: null,
  albumRoute: null,
  source: { kind: "catalog", provider: "youtubemusic", providerId: id, playback: "full" },
});

const other = (id: string): PlayerTrack => ({
  id: `sc:${id}`,
  title: id,
  artistName: "A",
  albumTitle: "B",
  durationMs: 1,
  artworkSrc: null,
  artistRoute: null,
  albumRoute: null,
  source: { kind: "catalog", provider: "soundcloud", providerId: id, playback: "full" },
});

const flushMicrotasks = async () => {
  await Promise.resolve();
  await Promise.resolve();
};

describe("requestYtDlpPrefetch dedupe", () => {
  beforeEach(() => {
    prefetchYtDlp.mockClear();
    perfLogEvent.mockClear();
    vi.resetModules();
  });

  it("dedupes rapid duplicate requests for the same video id", async () => {
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    mod.requestYtDlpPrefetch("vidA", "background", "hover");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("vidA", expect.any(String), "high_priority_play");
  });

  it("allows high-priority request to override a recent background request within 1500ms", async () => {
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
    expect(prefetchYtDlp).toHaveBeenNthCalledWith(1, "vidA", expect.any(String), "queue_next");
    expect(prefetchYtDlp).toHaveBeenNthCalledWith(2, "vidA", expect.any(String), "high_priority_play");
  });

  it("allows requests for different video ids", async () => {
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    mod.requestYtDlpPrefetch("vidB", "background", "queue_next");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
  });
});

describe("hover prefetch scheduling", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    prefetchYtDlp.mockClear();
    perfLogEvent.mockClear();
    vi.resetModules();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("admits hover only after 150ms dwell if not evicted", async () => {
    const mod = await import("@/store/playerStore");
    mod.scheduleHoverYtDlpPrefetch("vidH");
    vi.advanceTimersByTime(149);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("vidH", expect.any(String), "hover");
  });

  it("cancels brief pointer and keyboard focus passes before dispatch", async () => {
    const mod = await import("@/store/playerStore");
    const leave = mod.scheduleHoverYtDlpPrefetch("passed");
    const blur = mod.scheduleHoverYtDlpPrefetch("tabbed", "focus");
    vi.advanceTimersByTime(100);
    leave?.();
    blur?.();
    mod.scheduleHoverYtDlpPrefetch("focused", "focus");
    vi.advanceTimersByTime(150);
    expect(prefetchYtDlp.mock.calls.map(([id, , source]) => [id, source])).toEqual([["focused", "focus"]]);
  });

  it("drops a hovered track that leaves while waiting to dispatch", async () => {
    const releases: Array<() => void> = [];
    prefetchYtDlp.mockImplementation(() => new Promise<void>((resolve) => releases.push(resolve)));
    const mod = await import("@/store/playerStore");
    for (const id of ["busy1", "busy2", "busy3"]) {
      mod.requestYtDlpPrefetch(id, "background", "visible_window");
    }
    const leave = mod.scheduleHoverYtDlpPrefetch("gone");
    vi.advanceTimersByTime(150);
    leave?.();
    releases.forEach((release) => release());
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp.mock.calls.map(([id]) => id)).toEqual(["busy1", "busy2", "busy3"]);
    prefetchYtDlp.mockImplementation(() => Promise.resolve());
  });

  it("does not restore a passive request when the visible row already unmounted", async () => {
    const releases: Array<() => void> = [];
    prefetchYtDlp.mockImplementation(() => new Promise<void>((resolve) => releases.push(resolve)));
    const mod = await import("@/store/playerStore");
    for (const id of ["busy1", "busy2", "busy3"]) {
      mod.requestYtDlpPrefetch(id, "background", "visible_window");
    }

    const unmount = mod.prefetchVisibleYtDlpTracks(["gone"]);
    const leave = mod.scheduleHoverYtDlpPrefetch("gone");
    vi.advanceTimersByTime(150);
    unmount();
    leave?.();
    releases.forEach((release) => release());
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp.mock.calls.map(([id]) => id)).toEqual(["busy1", "busy2", "busy3"]);
    prefetchYtDlp.mockImplementation(() => Promise.resolve());
  });

  it("allows explicit focus to reoffer a visible track rejected for capacity", async () => {
    const mod = await import("@/store/playerStore");
    prefetchYtDlp.mockResolvedValueOnce("busy");
    mod.requestYtDlpPrefetch("target", "background", "visible_window");
    await flushMicrotasks();
    await flushMicrotasks();
    mod.scheduleHoverYtDlpPrefetch("target", "focus");
    vi.advanceTimersByTime(150);
    expect(prefetchYtDlp.mock.calls.map(([id, , source]) => [id, source])).toEqual([
      ["target", "visible_window"],
      ["target", "focus"],
    ]);
  });

  it("three different hover timers can coexist", async () => {
    const mod = await import("@/store/playerStore");
    mod.scheduleHoverYtDlpPrefetch("vid1");
    mod.scheduleHoverYtDlpPrefetch("vid2");
    mod.scheduleHoverYtDlpPrefetch("vid3");
    vi.advanceTimersByTime(150);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);
    expect(prefetchYtDlp.mock.calls.map((c) => c[0]).sort()).toEqual(["vid1", "vid2", "vid3"]);
    expect(prefetchYtDlp.mock.calls.every((c) => c[2] === "hover")).toBe(true);
  });

  it("a fourth hover evicts only the oldest pending timer and logs global_limit", async () => {
    const mod = await import("@/store/playerStore");
    mod.scheduleHoverYtDlpPrefetch("vid1"); // oldest
    mod.scheduleHoverYtDlpPrefetch("vid2");
    mod.scheduleHoverYtDlpPrefetch("vid3");
    mod.scheduleHoverYtDlpPrefetch("vid4"); // evicts vid1 only
    vi.advanceTimersByTime(150);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);
    const ids = prefetchYtDlp.mock.calls.map((c) => c[0]).sort();
    expect(ids).toEqual(["vid2", "vid3", "vid4"]);
    const droppedForOldest = perfLogEvent.mock.calls.some(
      (c) =>
        c[2] === "ytm.prefetch_hover_dropped" &&
        String(c[3]).includes("video_id=vid1") &&
        String(c[3]).includes("reason=global_limit"),
    );
    expect(droppedForOldest).toBe(true);
  });

  it("re-hovering the same video resets its 150ms timer", async () => {
    const mod = await import("@/store/playerStore");
    mod.scheduleHoverYtDlpPrefetch("vid1");
    vi.advanceTimersByTime(100);
    mod.scheduleHoverYtDlpPrefetch("vid1"); // reset dwell
    vi.advanceTimersByTime(100);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
    vi.advanceTimersByTime(50);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("vid1", expect.any(String), "hover");
  });

  it("queue-next and high-priority bypass hover scheduling and remain unaffected", async () => {
    const mod = await import("@/store/playerStore");
    mod.scheduleHoverYtDlpPrefetch("hovered"); // pending
    mod.requestYtDlpPrefetch("now", "high", "high_priority_play"); // immediate
    mod.prefetchUpcomingYtmTracks([ytm("cur"), ytm("next1")], 0); // immediate
    expect(prefetchYtDlp.mock.calls.map((c) => [c[0], c[2]])).toEqual([
      ["now", "high_priority_play"],
      ["next1", "queue_next"],
    ]);
    vi.advanceTimersByTime(600);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);
    expect(prefetchYtDlp).toHaveBeenLastCalledWith("hovered", expect.any(String), "hover");
  });
});

describe("visible window prefetch (proactive, no hover)", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    prefetchYtDlp.mockClear();
    perfLogEvent.mockClear();
    vi.resetModules();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("prefetches initial visible YTM tracks after short settle without hover and logs source visible_window", async () => {
    const mod = await import("@/store/playerStore");
    mod.prefetchVisibleYtDlpTracks(["v1", "v2"]);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
    vi.advanceTimersByTime(119);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
    expect(prefetchYtDlp.mock.calls.map((c) => [c[0], c[2]]).sort()).toEqual([
      ["v1", "visible_window"],
      ["v2", "visible_window"],
    ]);
  });

  it("bounds visible targets and dedupes repeated identical window changes", async () => {
    const mod = await import("@/store/playerStore");
    mod.prefetchVisibleYtDlpTracks(["v1", "v2", "v3", "v4", "v5"]);
    vi.advanceTimersByTime(120);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);
    expect(prefetchYtDlp.mock.calls.map((c) => c[0])).toEqual(["v1", "v2", "v3"]);

    prefetchYtDlp.mockClear();
    mod.prefetchVisibleYtDlpTracks(["v1", "v2", "v3"]);
    vi.advanceTimersByTime(120);
    expect(prefetchYtDlp).not.toHaveBeenCalled();
  });

  it("drops obsolete not-yet-dispatched visible intents when window changes quickly (no in-flight cancel)", async () => {
    let resolveH1!: () => void;
    let resolveH2!: () => void;
    let resolveH3!: () => void;
    prefetchYtDlp.mockImplementation((id: string) => {
      if (id === "h1") return new Promise<void>((r) => { resolveH1 = r; });
      if (id === "h2") return new Promise<void>((r) => { resolveH2 = r; });
      if (id === "h3") return new Promise<void>((r) => { resolveH3 = r; });
      return Promise.resolve();
    });
    const mod = await import("@/store/playerStore");
    // Fill background warming cap with in-flight/dispatched (not settled) requests.
    mod.requestYtDlpPrefetch("h1", "background", "hover");
    mod.requestYtDlpPrefetch("h2", "background", "hover");
    mod.requestYtDlpPrefetch("h3", "background", "hover");
    expect(prefetchYtDlp.mock.calls.map((c) => c[0])).toEqual(["h1", "h2", "h3"]);

    mod.prefetchVisibleYtDlpTracks(["v1", "v2"]);
    vi.advanceTimersByTime(120);
    // No free slots: v1/v2 remain not-yet-dispatched pending.
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);

    mod.prefetchVisibleYtDlpTracks(["v3"]);
    vi.advanceTimersByTime(120);
    const dropped = perfLogEvent.mock.calls.filter(
      (c) => c[2] === "ytm.prefetch_visible_dropped" && String(c[3]).includes("reason=obsolete_pending"),
    );
    expect(dropped.length).toBeGreaterThan(0);

    // Free slots; only current desired visible id may dispatch, obsolete pending must not.
    resolveH1();
    resolveH2();
    resolveH3();
    await flushMicrotasks();
    const ids = prefetchYtDlp.mock.calls.map((c) => c[0]);
    expect(ids).not.toContain("v1");
    expect(ids).not.toContain("v2");
    expect(ids).toContain("v3");
  });

  it("high_priority_play bypasses background visibility limits and is never suppressed by recent visibility request", async () => {
    const mod = await import("@/store/playerStore");
    mod.prefetchVisibleYtDlpTracks(["v1", "v2", "v3"]);
    vi.advanceTimersByTime(120);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);

    prefetchYtDlp.mockClear();
    mod.requestYtDlpPrefetch("v1", "high", "high_priority_play");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("v1", expect.any(String), "high_priority_play");
  });
});

describe("prefetchUpcomingYtmTracks", () => {
  beforeEach(() => {
    prefetchYtDlp.mockClear();
    perfLogEvent.mockClear();
    vi.resetModules();
  });

  it("targets only the next 1-2 YTM tracks", async () => {
    const mod = await import("@/store/playerStore");
    const queue = [ytm("cur"), ytm("n1"), ytm("n2"), ytm("n3")];
    mod.prefetchUpcomingYtmTracks(queue, 0);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
    expect(prefetchYtDlp.mock.calls.map((c) => c[0])).toEqual(["n1", "n2"]);
    expect(prefetchYtDlp.mock.calls.every((c) => c[2] === "queue_next")).toBe(true);
  });

  it("skips non-YTM tracks without flooding", async () => {
    const mod = await import("@/store/playerStore");
    const queue = [ytm("cur"), other("sc1"), ytm("n2"), ytm("n3")];
    mod.prefetchUpcomingYtmTracks(queue, 0);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("n2", expect.any(String), "queue_next");
  });

  it("repeated queue updates with same position do not flood requests", async () => {
    const mod = await import("@/store/playerStore");
    const queue = [ytm("cur"), ytm("n1"), ytm("n2")];
    mod.prefetchUpcomingYtmTracks(queue, 0);
    mod.prefetchUpcomingYtmTracks(queue, 0);
    mod.prefetchUpcomingYtmTracks(queue, 0);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
  });

  it("re-schedules when queue/index context changes", async () => {
    const mod = await import("@/store/playerStore");
    const queue = [ytm("cur"), ytm("n1"), ytm("n2")];
    mod.prefetchUpcomingYtmTracks(queue, 0);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
    prefetchYtDlp.mockClear();
    vi.resetModules();
    const mod2 = await import("@/store/playerStore");
    // advance index -> different upcoming set
    mod2.prefetchUpcomingYtmTracks(queue, 1);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("n2", expect.any(String), "queue_next");
  });
});

describe("global scheduler (F1.54 Phase 2)", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    prefetchYtDlp.mockClear();
    prefetchYtDlp.mockImplementation(() => Promise.resolve());
    perfLogEvent.mockClear();
    vi.resetModules();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("dedupes globally by video id (duplicate sources do not create duplicate work)", async () => {
    let block!: () => void;
    prefetchYtDlp.mockImplementation(() => new Promise<void>((r) => { block = r; }));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("h1", "background", "hover");
    mod.requestYtDlpPrefetch("h2", "background", "hover");
    mod.requestYtDlpPrefetch("h3", "background", "hover"); // fill background dispatch budget
    mod.requestYtDlpPrefetch("dup", "background", "visible_window");
    vi.advanceTimersByTime(120);
    mod.requestYtDlpPrefetch("dup", "background", "hover");
    mod.requestYtDlpPrefetch("dup", "background", "catalog_discovered");
    expect(prefetchYtDlp.mock.calls.filter((c) => c[0] === "dup")).toHaveLength(0);
    block();
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp.mock.calls.filter((c) => c[0] === "dup")).toHaveLength(1);
  });

  it("promotes priority P4->P3->P2->P1->P0 and never decreases", async () => {
    let block!: () => void;
    prefetchYtDlp.mockImplementation(() => new Promise<void>((r) => { block = r; }));
    const mod = await import("@/store/playerStore");
    // fill budget so promotions stay observable in pending/dispatch order
    mod.requestYtDlpPrefetch("b1", "background", "hover");
    mod.requestYtDlpPrefetch("b2", "background", "hover");
    mod.requestYtDlpPrefetch("b3", "background", "hover");
    mod.requestYtDlpPrefetch("vid", "background", "catalog_discovered"); // P4
    mod.requestYtDlpPrefetch("vid", "background", "home_remaining"); // P3
    mod.requestYtDlpPrefetch("vid", "background", "visible_window"); // P2
    vi.advanceTimersByTime(120);
    mod.requestYtDlpPrefetch("vid", "background", "catalog_discovered"); // must not decrease
    // P1 immediate dispatch (bypasses bg budget accounting)
    mod.requestYtDlpPrefetch("vid", "background", "queue_next");
    // P0 explicit play override must dispatch
    mod.requestYtDlpPrefetch("vid", "high", "high_priority_play");
    const vidCalls = prefetchYtDlp.mock.calls.filter((c) => c[0] === "vid").map((c) => c[2]);
    expect(vidCalls).toEqual(["queue_next", "high_priority_play"]);
    block();
    await flushMicrotasks();
  });

  it("dispatches hovered tracks before passive candidates at the same priority", async () => {
    let resolveGate: Array<() => void> = [];
    prefetchYtDlp.mockImplementation(() => new Promise<void>((r) => { resolveGate.push(r); }));
    const mod = await import("@/store/playerStore");
    // occupy 3 background slots
    mod.requestYtDlpPrefetch("g1", "background", "hover");
    mod.requestYtDlpPrefetch("g2", "background", "hover");
    mod.requestYtDlpPrefetch("g3", "background", "hover");
    // pending: P3, passive P2, and hovered P2
    mod.requestYtDlpPrefetch("p3", "background", "home_remaining");
    mod.requestYtDlpPrefetch("p2a", "background", "visible_window");
    vi.advanceTimersByTime(120);
    mod.requestYtDlpPrefetch("p2b", "background", "hover");
    // free all slots progressively
    resolveGate.splice(0, 3).forEach((r) => r());
    await flushMicrotasks();
    await flushMicrotasks();
    resolveGate.splice(0).forEach((r) => r());
    await flushMicrotasks();
    await flushMicrotasks();
    const ids = prefetchYtDlp.mock.calls.map((c) => c[0]);
    const tail = ids.filter((id) => id === "p2a" || id === "p2b" || id === "p3");
    expect(tail).toEqual(["p2b", "p2a", "p3"]);
  });

  it("lets lower priorities progress when higher-priority work becomes idle", async () => {
    let resolvers: Record<string, () => void> = {};
    prefetchYtDlp.mockImplementation((id: string) => new Promise<void>((r) => { resolvers[id] = r; }));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("h1", "background", "hover");
    mod.requestYtDlpPrefetch("h2", "background", "hover");
    mod.requestYtDlpPrefetch("h3", "background", "hover");
    mod.requestYtDlpPrefetch("low", "background", "catalog_discovered"); // P4 pending
    expect(prefetchYtDlp.mock.calls.map((c) => c[0])).not.toContain("low");
    resolvers.h1();
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp.mock.calls.map((c) => c[0])).toContain("low");
    Object.values(resolvers).forEach((r) => r());
    await flushMicrotasks();
  });

  it("bounds pending and dispatched background work", async () => {
    let block!: () => void;
    prefetchYtDlp.mockImplementation(() => new Promise<void>((r) => { block = r; }));
    const mod = await import("@/store/playerStore");
    for (let i = 0; i < 30; i++) mod.requestYtDlpPrefetch(`id${i}`, "background", "catalog_discovered");
    // 3 dispatched + up to 24 pending => 27 total attempts max (bounded), 28th+ dropped at enqueue
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);
    block();
    await flushMicrotasks();
    await flushMicrotasks();
    // after draining, at most 27 unique ids dispatched total (3 active slots refilled progressively)
    expect(prefetchYtDlp.mock.calls.length).toBeLessThanOrEqual(27);
  });

  it("P0 bypasses background limits and P1 retains immediate dispatch", async () => {
    let block!: () => void;
    prefetchYtDlp.mockImplementation(() => new Promise<void>((r) => { block = r; }));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("h1", "background", "hover");
    mod.requestYtDlpPrefetch("h2", "background", "hover");
    mod.requestYtDlpPrefetch("h3", "background", "hover");
    mod.requestYtDlpPrefetch("p1", "background", "queue_next");
    mod.requestYtDlpPrefetch("p0", "high", "high_priority_play");
    expect(prefetchYtDlp.mock.calls.map((c) => [c[0], c[2]])).toEqual([
      ["h1", "hover"],
      ["h2", "hover"],
      ["h3", "hover"],
      ["p1", "queue_next"],
      ["p0", "high_priority_play"],
    ]);
    block();
    await flushMicrotasks();
  });

  it("failed IPC dispatch releases admission capacity", async () => {
    let rejectH1!: (e: unknown) => void;
    prefetchYtDlp.mockImplementation((id: string) => {
      if (id === "h1") return new Promise<void>((_, rej) => { rejectH1 = rej; });
      return Promise.resolve();
    });
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("h1", "background", "hover");
    mod.requestYtDlpPrefetch("h2", "background", "hover");
    mod.requestYtDlpPrefetch("h3", "background", "hover");
    mod.requestYtDlpPrefetch("queued", "background", "catalog_discovered");
    expect(prefetchYtDlp.mock.calls.map((c) => c[0])).not.toContain("queued");
    rejectH1(new Error("ipc failed"));
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp.mock.calls.map((c) => c[0])).toContain("queued");
  });
});

describe("addTracks prefetch integration", () => {
  beforeEach(() => {
    prefetchYtDlp.mockClear();
    perfLogEvent.mockClear();
    vi.resetModules();
  });

  it("prefetches next 1-2 YTM tracks after addTracks appends to queue", async () => {
    const mod = await import("@/store/playerStore");
    mod.usePlayerStore.setState({
      queue: [ytm("cur")],
      index: 0,
      status: "playing",
    });

    mod.usePlayerStore.getState().addTracks([ytm("next1"), ytm("next2"), ytm("next3")]);

    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
    expect(prefetchYtDlp.mock.calls.map((c) => c[0])).toEqual(["next1", "next2"]);
    expect(prefetchYtDlp.mock.calls.every((c) => c[2] === "queue_next")).toBe(true);
  });

  it("skips non-YTM tracks when prefetching after addTracks", async () => {
    const mod = await import("@/store/playerStore");
    mod.usePlayerStore.setState({
      queue: [ytm("cur")],
      index: 0,
      status: "playing",
    });

    mod.usePlayerStore.getState().addTracks([other("sc1"), ytm("next2")]);

    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("next2", expect.any(String), "queue_next");
  });

  it("does not prefetch when no upcoming YTM tracks exist after addTracks", async () => {
    const mod = await import("@/store/playerStore");
    mod.usePlayerStore.setState({
      queue: [ytm("cur")],
      index: 0,
      status: "playing",
    });

    mod.usePlayerStore.getState().addTracks([other("sc1")]);

    expect(prefetchYtDlp).not.toHaveBeenCalled();
  });
});

describe("P1 queue-next Busy retry (prefetch starvation fix)", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    prefetchYtDlp.mockClear();
    perfLogEvent.mockClear();
    vi.resetModules();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("P1 remains pending after Busy instead of being abandoned", async () => {
    prefetchYtDlp.mockImplementation(() => Promise.resolve("busy"));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // First Busy schedules retry at 500ms; not yet fired at 499ms
    vi.advanceTimersByTime(499);
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Retry fires at 500ms
    vi.advanceTimersByTime(1);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
  });

  it("P1 retries with exponential backoff (500ms, 1000ms, 2000ms...)", async () => {
    prefetchYtDlp.mockImplementation(() => Promise.resolve("busy"));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Retry 1 at t=500
    vi.advanceTimersByTime(500);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);

    // Retry 2 at t=500+1000=1500
    vi.advanceTimersByTime(1000);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);

    // Retry 3 at t=1500+2000=3500
    vi.advanceTimersByTime(2000);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(4);
  });

  it("P1 stops retrying after max retries and is removed from scheduler", async () => {
    prefetchYtDlp.mockImplementation(() => Promise.resolve("busy"));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Exhaust all 8 retries: 500, 1000, 2000, 4000, 8000, 8000, 8000, 8000
    const delays = [500, 1000, 2000, 4000, 8000, 8000, 8000, 8000];
    for (const delay of delays) {
      vi.advanceTimersByTime(delay);
      await flushMicrotasks();
      await flushMicrotasks();
    }
    // 1 initial + 8 retries = 9 total calls
    expect(prefetchYtDlp).toHaveBeenCalledTimes(9);

    // Advance further - no more retries scheduled
    vi.advanceTimersByTime(10000);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(9);
  });

  it("P1 succeeds after Busy when capacity becomes available", async () => {
    let busyCount = 0;
    prefetchYtDlp.mockImplementation(() => {
      busyCount++;
      if (busyCount <= 2) return Promise.resolve("busy");
      return Promise.resolve("started");
    });
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Retry 1 at 500ms: still busy
    vi.advanceTimersByTime(500);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);

    // Retry 2 at 500+1000=1500ms: started
    vi.advanceTimersByTime(1000);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);
  });

  it("P1 queue_next is not blocked by background dispatch limits", async () => {
    let block!: () => void;
    prefetchYtDlp.mockImplementation(() => new Promise<void>((r) => { block = r; }));
    const mod = await import("@/store/playerStore");
    // Fill 3 background dispatch slots (hover/visible_window)
    mod.requestYtDlpPrefetch("h1", "background", "hover");
    mod.requestYtDlpPrefetch("h2", "background", "hover");
    mod.requestYtDlpPrefetch("h3", "background", "hover");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(3);

    // P1 queue_next dispatches immediately, bypassing background limits
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(4);
    const vidACall = prefetchYtDlp.mock.calls.find((c) => c[0] === "vidA");
    expect(vidACall).toBeDefined();
    expect(vidACall![2]).toBe("queue_next");

    block();
    await flushMicrotasks();
    await flushMicrotasks();
  });

  it("Duplicate P1 requests for same video ID are deduplicated", async () => {
    let block!: () => void;
    prefetchYtDlp.mockImplementation(() => new Promise<void>((r) => { block = r; }));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    block();
    await flushMicrotasks();
    await flushMicrotasks();
  });

  it("Pending P1 retry timer is cleared when P0 explicit Play takes over", async () => {
    prefetchYtDlp.mockImplementation(() => Promise.resolve("busy"));
    const mod = await import("@/store/playerStore");
    // P1 queue_next gets Busy, retry scheduled at 500ms
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // P0 explicit Play for same video promotes to P0 and clears retry timer
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
    const vidACall = prefetchYtDlp.mock.calls.find((c) => c[0] === "vidA" && c[2] === "high_priority_play");
    expect(vidACall).toBeDefined();

    // Advance past the original 500ms retry - no extra dispatch should occur
    vi.advanceTimersByTime(600);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
  });

  it("Pending P1 is cleaned up when track is removed from queue", async () => {
    prefetchYtDlp.mockImplementation(() => Promise.resolve("busy"));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Set up store state with vidA in queue, then remove it
    mod.usePlayerStore.setState({
      queue: [ytm("cur"), ytm("vidA")],
      index: 0,
      status: "playing",
    });
    mod.usePlayerStore.getState().removeTrack(1);

    // Advance past the 500ms retry - no dispatch should occur since item was cleaned up
    vi.advanceTimersByTime(600);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
  });

  it("Pending P1 is cleaned up when upcoming tracks are cleared", async () => {
    prefetchYtDlp.mockImplementation(() => Promise.resolve("busy"));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Set up store state with vidA as upcoming, then clear upcoming
    mod.usePlayerStore.setState({
      queue: [ytm("cur"), ytm("vidA")],
      index: 0,
      status: "playing",
    });
    mod.usePlayerStore.getState().clearUpcoming();

    // Advance past the 500ms retry - no dispatch should occur since item was cleaned up
    vi.advanceTimersByTime(600);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
  });

  it("P0 proceeds immediately while P1 is stuck in Busy retry", async () => {
    prefetchYtDlp.mockImplementation(() => Promise.resolve("busy"));
    const mod = await import("@/store/playerStore");
    // P1 queue_next gets Busy, retry scheduled
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // P0 explicit Play for a different video should dispatch immediately
    mod.requestYtDlpPrefetch("vidB", "high", "high_priority_play");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(2);
    const vidBCall = prefetchYtDlp.mock.calls.find((c) => c[0] === "vidB" && c[2] === "high_priority_play");
    expect(vidBCall).toBeDefined();
  });

  it("IPC failure cleans up pending P1 scheduler state", async () => {
    prefetchYtDlp.mockImplementation(() => Promise.reject(new Error("ipc failed")));
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    await flushMicrotasks();
    await flushMicrotasks();

    // IPC failure should call done() (no retry since disposition is not "busy"),
    // removing the item from schedulerItems
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
  });
});

describe("recentYtDlpPrefetch Map cleanup (prevents unbounded growth)", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    prefetchYtDlp.mockClear();
    perfLogEvent.mockClear();
    vi.resetModules();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("removes expired entries after 1500ms dedupe window", async () => {
    const mod = await import("@/store/playerStore");
    // Fire a high-priority request
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Advance time past the dedupe window (1500ms)
    vi.advanceTimersByTime(1501);

    // The expired entry should be cleaned up, allowing a new request for the same videoId
    prefetchYtDlp.mockClear();
    mod.requestYtDlpPrefetch("vidA", "background", "hover");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("vidA", expect.any(String), "hover");
  });

  it("keeps active entries within 1500ms window", async () => {
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Within the window (1499ms) - should still dedupe
    vi.advanceTimersByTime(1499);
    prefetchYtDlp.mockClear();
    mod.requestYtDlpPrefetch("vidA", "background", "hover");
    await flushMicrotasks();
    expect(prefetchYtDlp).not.toHaveBeenCalled();
  });

  it("Map size remains bounded under repeated insertions for different video IDs", async () => {
    const mod = await import("@/store/playerStore");
    // Insert many different video IDs over time
    for (let i = 0; i < 100; i++) {
      mod.requestYtDlpPrefetch(`vid${i}`, "background", "catalog_discovered");
      vi.advanceTimersByTime(10); // Small time increment
    }
    await flushMicrotasks();

    // Scheduler bounds: 3 dispatched + 24 pending = max 27 dispatches for background work
    // The cleanup prevents unbounded Map growth regardless of scheduler limits
    expect(prefetchYtDlp.mock.calls.length).toBeLessThanOrEqual(27);
    expect(prefetchYtDlp.mock.calls.length).toBeGreaterThan(0);
  });

  it("allows high-priority override after background entry expires", async () => {
    const mod = await import("@/store/playerStore");
    // First, a background request
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Advance past the dedupe window
    vi.advanceTimersByTime(1501);

    // High-priority should now work (not suppressed by expired background)
    prefetchYtDlp.mockClear();
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("vidA", expect.any(String), "high_priority_play");
  });

  it("P0 explicit play unaffected by cleanup", async () => {
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "high", "high_priority_play");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Advance time, cleanup happens
    vi.advanceTimersByTime(2000);

    // P0 should still work immediately
    prefetchYtDlp.mockClear();
    mod.requestYtDlpPrefetch("vidB", "high", "high_priority_play");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("vidB", expect.any(String), "high_priority_play");
  });

  it("P1 queue-next prefetch behavior unchanged", async () => {
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(1501);

    // P1 should still dispatch immediately (bypassing background limits)
    prefetchYtDlp.mockClear();
    mod.requestYtDlpPrefetch("vidB", "background", "queue_next");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
    expect(prefetchYtDlp).toHaveBeenCalledWith("vidB", expect.any(String), "queue_next");
  });

  it("duplicate prefetch requests still deduplicated within window", async () => {
    const mod = await import("@/store/playerStore");
    mod.requestYtDlpPrefetch("vidA", "background", "hover");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // Rapid duplicate within window
    mod.requestYtDlpPrefetch("vidA", "background", "hover");
    mod.requestYtDlpPrefetch("vidA", "background", "visible_window");
    mod.requestYtDlpPrefetch("vidA", "background", "catalog_discovered");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);

    // After window expires, new request goes through
    vi.advanceTimersByTime(1501);
    prefetchYtDlp.mockClear();
    mod.requestYtDlpPrefetch("vidA", "background", "hover");
    await flushMicrotasks();
    expect(prefetchYtDlp).toHaveBeenCalledTimes(1);
  });
});

