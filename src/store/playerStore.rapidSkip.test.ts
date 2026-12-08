import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { expect, it, vi } from "vitest";
import type { PlayerTrack } from "@/playback/types";
import { usePlayerStore, useProgressStore } from "./playerStore";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

it("keeps the final Skip selected when older MPV replies and terminal events arrive late", async () => {
  const pending: {
    playbackRequestId: string;
    videoId: string;
    selectionOrder: { clientId: number; sequence: number };
    resolve: (generation: number) => void;
    reject: (error: Error) => void;
  }[] = [];
  vi.mocked(invoke).mockImplementation((command, args) => {
    if (command === "player_prepare") return Promise.resolve(7);
    if (command === "player_play") {
      const { playbackRequestId, request, selectionOrder } = args as {
        playbackRequestId: string;
        request: { providerId: string };
        selectionOrder: { clientId: number; sequence: number };
      };
      return new Promise<number>((resolve, reject) => {
        pending.push({ playbackRequestId, videoId: request.providerId, selectionOrder, resolve, reject });
      });
    }
    return Promise.resolve();
  });
  let eventCallback: (event: { event: string; id: number; payload: unknown }) => void = () => {
    throw new Error("MPV listener not attached");
  };
  vi.mocked(listen).mockImplementation(async (_event, handler) => {
    eventCallback = handler;
    return () => {};
  });
  const emit = (index: number, payload: Record<string, unknown>, generation = index + 1) => {
    eventCallback({
      event: "player://event",
      id: 1,
      payload: { generation, playbackRequestId: pending[index].playbackRequestId, ...payload },
    });
  };
  const tracks: PlayerTrack[] = ["first", "second", "final", "unexpected"].map((id) => ({
    id,
    title: id,
    artistName: "",
    albumTitle: null,
    artworkSrc: null,
    durationMs: 2000,
    artistRoute: null,
    albumRoute: null,
    source: { kind: "catalog", provider: "youtubemusic", providerId: id, playback: "full" },
  }));
  usePlayerStore.setState({ autoplay: false });
  const player = usePlayerStore.getState();

  player.playQueue(tracks);
  await vi.waitFor(() => expect(pending).toHaveLength(1));
  player.next();
  await vi.waitFor(() => expect(pending).toHaveLength(2));
  player.next();
  await vi.waitFor(() => expect(pending).toHaveLength(3));
  expect(pending.map(({ videoId }) => videoId)).toEqual(["first", "second", "final"]);
  expect(pending.map(({ selectionOrder }) => selectionOrder)).toEqual([
    { clientId: 7, sequence: 1 },
    { clientId: 7, sequence: 2 },
    { clientId: 7, sequence: 3 },
  ]);

  emit(0, { type: "ended" });
  emit(1, { type: "error", message: "old stream failed" });
  emit(1, { type: "progress", positionMs: 900, durationMs: 2000 });
  expect(usePlayerStore.getState()).toMatchObject({ index: 2, status: "loading", error: null });
  expect(useProgressStore.getState().positionMs).toBe(0);

  emit(2, { type: "state", status: "playing" });
  pending[2].resolve(3);
  pending[0].resolve(1);
  pending[1].reject(new Error("a newer playback request replaced this one"));
  await Promise.resolve();
  await Promise.resolve();
  emit(0, { type: "ended" });
  emit(2, { type: "progress", positionMs: 400, durationMs: 2000 });
  expect(usePlayerStore.getState()).toMatchObject({ index: 2, status: "playing", error: null });
  expect(useProgressStore.getState().positionMs).toBe(400);
  expect(pending).toHaveLength(3);
});
