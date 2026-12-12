import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useAuthStore } from "@/store/authStore";
import { useImportStore } from "@/store/importStore";
import { useLibraryStore } from "@/store/libraryStore";
import { useNavigationStore } from "@/store/navigationStore";
import { Sidebar } from "./Sidebar";

vi.mock("@/services/perfApi", () => ({ artworkLogWrite: vi.fn() }));

function route() {
  const { history, index } = useNavigationStore.getState();
  return history[index];
}

const button = (name: string) => screen.getByRole("button", { name });

afterEach(cleanup);

beforeEach(() => {
  useNavigationStore.setState(useNavigationStore.getInitialState());
  useAuthStore.setState(useAuthStore.getInitialState());
  useImportStore.setState(useImportStore.getInitialState());
  useLibraryStore.setState(useLibraryStore.getInitialState());
});

describe("Sidebar", () => {
  it("routes each rail destination and marks only the current route", () => {
    render(<Sidebar />);
    expect(button("Home")).toHaveAttribute("aria-current", "page");
    for (const [label, page] of [
      ["Search", "search"],
      ["Your Library", "library"],
      ["Playlists", "playlists"],
      ["Liked Songs", "liked"],
      ["Inbox", "inbox"],
      ["Home", "home"],
    ]) {
      fireEvent.click(button(label));
      expect(route()).toEqual({ page });
      expect(document.querySelectorAll('[aria-current="page"]')).toHaveLength(1);
      expect(button(label)).toHaveAttribute("aria-current", "page");
    }
    fireEvent.click(button("Import Music"));
    expect(useImportStore.getState().dialogOpen).toBe(true);
  });

  it("shows account initials and supports keyboard dismissal and both profile actions", () => {
    useAuthStore.setState({ user: { userId: "test", email: "", name: "Alex Rivera" } });
    render(<Sidebar />);
    const trigger = button("Profile menu");
    expect(trigger).toHaveTextContent("AR");
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(button("Profile")).toHaveFocus();
    fireEvent.keyDown(button("Profile"), { key: "Escape" });
    expect(trigger).toHaveFocus();
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(trigger);
    fireEvent.click(button("Profile"));
    expect(route()).toEqual({ page: "profile", id: "me" });
    expect(trigger).toHaveFocus();
    fireEvent.click(trigger);
    expect(button("Profile")).toHaveAttribute("aria-current", "page");
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("group", { name: "Profile menu" })).not.toBeInTheDocument();

    fireEvent.click(trigger);
    fireEvent.click(button("Settings"));
    expect(route()).toEqual({ page: "settings" });
    expect(trigger).toHaveFocus();
  });

  it("keeps direct shortcuts when playlists exist and highlights their rail destination", () => {
    useLibraryStore.setState({ playlists: [{
      id: 8, name: "Evening rotation", createdAt: 0, updatedAt: 0,
      trackCount: 0, durationMs: 0, artworkPath: null,
    }] });
    render(<Sidebar />);
    const shortcuts = screen.getByRole("list", { name: "Playlist shortcuts" });
    fireEvent.click(within(shortcuts).getByRole("button", { name: "Evening rotation" }));
    expect(route()).toEqual({ page: "playlist", id: 8 });
    expect(button("Playlists")).toHaveAttribute("aria-current", "page");
    expect(button("Evening rotation")).toHaveAttribute("data-current", "true");
  });
});
