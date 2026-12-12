import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { useState } from "react";
import { QueueDrawer } from "@/components/queue/QueueDrawer";
import type { PlayerTrack } from "@/playback/types";
import { useNavigationStore } from "@/store/navigationStore";
import { usePlayerStore, useProgressStore } from "@/store/playerStore";
import { NowPlayingView } from "./NowPlayingView";

vi.mock("@/services/perfApi", () => ({ perfLogEvent: vi.fn(), artworkLogWrite: vi.fn() }));

const track: PlayerTrack = {
  id: "local:1", title: "First track", artistName: "First artist", albumTitle: "First album",
  artworkSrc: null, durationMs: 200_000, source: { kind: "local", filePath: "/test.mp3" },
  artistRoute: { page: "artist", id: 1 }, albumRoute: { page: "album", id: 1 },
};
const second = { ...track, id: "local:2", title: "Second track" };
const third = { ...track, id: "local:3", title: "Third track" };
const tracks = [track, second, third];

beforeEach(() => {
  useNavigationStore.setState(useNavigationStore.getInitialState());
  usePlayerStore.setState(usePlayerStore.getInitialState());
  useProgressStore.setState({ positionMs: 0, durationMs: 0 });
});

// jsdom exposes the element but does not implement its top-layer methods.
const dialogMethods = HTMLDialogElement.prototype;
const originalShowModal = Object.getOwnPropertyDescriptor(dialogMethods, "showModal");
const originalClose = Object.getOwnPropertyDescriptor(dialogMethods, "close");
beforeAll(() => {
  Object.defineProperties(dialogMethods, {
    showModal: { configurable: true, value(this: HTMLDialogElement) { this.open = true; } },
    close: { configurable: true, value(this: HTMLDialogElement) { this.open = false; } },
  });
});
afterEach(cleanup);
afterAll(() => {
  if (originalShowModal) Object.defineProperty(dialogMethods, "showModal", originalShowModal);
  else Reflect.deleteProperty(dialogMethods, "showModal");
  if (originalClose) Object.defineProperty(dialogMethods, "close", originalClose);
  else Reflect.deleteProperty(dialogMethods, "close");
});

const button = (name: string) => screen.getByRole("button", { name });

function Stage({ onClose }: { onClose: () => void }) {
  const [queueOpen, setQueueOpen] = useState(false);
  return (
    <>
      <NowPlayingView onClose={onClose} onToggleQueue={() => setQueueOpen(!queueOpen)} queueOpen={queueOpen} />
      {queueOpen && <QueueDrawer onClose={() => setQueueOpen(false)} />}
    </>
  );
}

describe("Now Playing", () => {
  it("keeps seek, volume and transport controls on the existing store actions", () => {
    const seek = vi.fn(), setVolume = vi.fn(), toggle = vi.fn(), next = vi.fn(), previous = vi.fn();
    usePlayerStore.setState({ queue: tracks, index: 0, status: "playing", seek, setVolume, toggle, next, previous });
    useProgressStore.setState({ positionMs: 5_000, durationMs: track.durationMs });
    render(<Stage onClose={vi.fn()} />);
    expect(screen.getByRole("heading", { name: track.title })).toBeVisible();
    expect(screen.getByRole("slider", { name: "Seek" })).toHaveValue("5000");
    fireEvent.change(screen.getByRole("slider", { name: "Seek" }), { target: { value: "12500" } });
    fireEvent.change(screen.getByRole("slider", { name: "Volume" }), { target: { value: "0.3" } });
    fireEvent.click(button("Pause"));
    fireEvent.click(button("Next"));
    fireEvent.click(button("Previous"));
    expect(seek).toHaveBeenCalledWith(12_500);
    expect(setVolume).toHaveBeenCalledWith(0.3);
    expect(toggle).toHaveBeenCalledOnce();
    expect(next).toHaveBeenCalledOnce();
    expect(previous).toHaveBeenCalledOnce();
  });

  it("opens the shared queue and uses the existing selection, reorder, and removal actions", () => {
    const playQueue = vi.fn(), moveTrack = vi.fn(), removeTrack = vi.fn();
    usePlayerStore.setState({ queue: tracks, index: 0, playQueue, moveTrack, removeTrack });
    render(<Stage onClose={vi.fn()} />);
    fireEvent.click(button("Queue"));
    const queue = within(screen.getByRole("dialog", { name: "Queue" }));
    expect(queue.getByText(track.title).closest("[aria-current]")).toHaveAttribute("aria-current", "true");
    fireEvent.keyDown(queue.getByRole("tab", { name: "Queue (3)" }), { key: "ArrowRight" });
    expect(queue.getByRole("tab", { name: "Lyrics" })).toHaveFocus();
    expect(queue.getByRole("tabpanel", { name: "Lyrics" })).toHaveTextContent("No lyrics available");
    fireEvent.click(queue.getByRole("tab", { name: "Queue (3)" }));
    fireEvent.click(queue.getByRole("button", { name: `Play ${second.title}` }));
    fireEvent.click(queue.getByRole("button", { name: `Move ${third.title} up` }));
    fireEvent.click(queue.getByRole("button", { name: `Remove ${second.title}` }));
    expect(playQueue).toHaveBeenCalledWith(tracks, 1);
    expect(moveTrack).toHaveBeenCalledWith(2, 1);
    expect(removeTrack).toHaveBeenCalledWith(1);
    fireEvent.click(queue.getByRole("button", { name: "Close queue" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("keeps a focused artist link during an automatic track change", () => {
    usePlayerStore.setState({ queue: tracks, index: 0, status: "playing" });
    render(<Stage onClose={vi.fn()} />);
    const artist = button(track.artistName!);
    artist.focus();

    act(() => usePlayerStore.setState({ index: 1 }));

    expect(screen.getByRole("heading", { name: second.title })).toBeVisible();
    expect(artist).toHaveFocus();
  });

  it("opens the real queue from the next track shown on the stage", () => {
    usePlayerStore.setState({ queue: tracks, index: 0 });
    render(<Stage onClose={vi.fn()} />);
    fireEvent.click(button("Up next, Second track"));
    expect(screen.getByRole("dialog", { name: "Queue" })).toBeVisible();
    expect(button("Play Second track")).toBeVisible();
  });

  it("shows the empty session, focuses Back, and dismisses with Escape", () => {
    const onClose = vi.fn();
    render(<Stage onClose={onClose} />);
    expect(button("Back to browsing")).toHaveFocus();
    expect(screen.getByRole("heading", { name: "Nothing playing" })).toBeVisible();
    fireEvent.keyDown(button("Back to browsing"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledOnce();
  });
});
