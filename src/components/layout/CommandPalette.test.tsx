import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { useNavigationStore } from "@/store/navigationStore";
import { CommandPalette } from "./CommandPalette";

afterEach(cleanup);

describe("CommandPalette", () => {
  beforeEach(() => {
    useNavigationStore.setState({ history: [{ page: "home" }], index: 0, query: "" });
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
