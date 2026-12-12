import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { useNavigationStore } from "@/store/navigationStore";
import { CommandPalette } from "./CommandPalette";

const dialogMethods = HTMLDialogElement.prototype;
const originalShow = Object.getOwnPropertyDescriptor(dialogMethods, "showModal");
const originalClose = Object.getOwnPropertyDescriptor(dialogMethods, "close");
beforeAll(() => {
  // jsdom has a dialog element, but no top layer.
  Object.defineProperties(dialogMethods, {
    showModal: { configurable: true, value(this: HTMLDialogElement) { this.open = true; } },
    close: { configurable: true, value(this: HTMLDialogElement) { this.open = false; } },
  });
});
afterEach(cleanup);
afterAll(() => {
  if (originalShow) Object.defineProperty(dialogMethods, "showModal", originalShow);
  else Reflect.deleteProperty(dialogMethods, "showModal");
  if (originalClose) Object.defineProperty(dialogMethods, "close", originalClose);
  else Reflect.deleteProperty(dialogMethods, "close");
});

describe("CommandPalette", () => {
  beforeEach(() => {
    useNavigationStore.setState({ history: [{ page: "home" }], index: 0, query: "" });
  });

  it("moves focus into Jump To and restores the trigger on Escape", () => {
    render(<><button>Jump to</button><CommandPalette onOpenNowPlaying={() => {}} /></>);
    const trigger = screen.getByRole("button", { name: "Jump to" });
    trigger.focus();
    fireEvent.keyDown(trigger, { key: "k", ctrlKey: true });

    const input = screen.getByRole("combobox");
    expect(input).toHaveFocus();
    fireEvent.keyDown(input, { key: "Escape" });

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("opens with Ctrl+K and navigates to a selected page", () => {
    render(<CommandPalette onOpenNowPlaying={() => {}} />);

    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    const input = screen.getByRole("combobox");
    fireEvent.change(input, { target: { value: "Liked Songs" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(useNavigationStore.getState().history[useNavigationStore.getState().index]).toEqual({ page: "liked" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("routes arbitrary input through the existing Search view", () => {
    render(<CommandPalette onOpenNowPlaying={() => {}} />);

    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    const input = screen.getByRole("combobox");
    fireEvent.change(input, { target: { value: "ambient" } });
    fireEvent.keyDown(input, { key: "Enter" });

    const state = useNavigationStore.getState();
    expect(state.history[state.index]).toEqual({ page: "search" });
    expect(state.query).toBe("ambient");
  });
});
