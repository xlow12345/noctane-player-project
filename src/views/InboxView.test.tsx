import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { useNavigationStore } from "@/store/navigationStore";
import { InboxView } from "./InboxView";

afterEach(cleanup);

describe("InboxView", () => {
  beforeEach(() => {
    useNavigationStore.setState({ history: [{ page: "home" }, { page: "inbox" }], index: 1 });
  });

  it("shows the unconfigured inbox state without sample shares", () => {
    render(<InboxView />);

    expect(screen.getByRole("heading", { name: "Shared with you" })).toBeInTheDocument();
    expect(screen.getByText("Your inbox is empty")).toBeInTheDocument();
    expect(screen.getByText(/Friend-to-friend sharing is not connected yet/)).toBeInTheDocument();
    expect(screen.queryByText("Alex")).not.toBeInTheDocument();
  });

  it("uses navigation history for the back control", () => {
    const { getByRole } = render(<InboxView />);

    fireEvent.click(getByRole("button", { name: "Go back" }));

    expect(useNavigationStore.getState().history[useNavigationStore.getState().index]).toEqual({ page: "home" });
  });
});
