import { describe, expect, it, vi } from "vitest";

const invoke = vi.fn((..._args: unknown[]) => Promise.resolve());

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: unknown) => invoke(cmd, args),
}));

import { catalogApi } from "./catalogApi";

describe("catalogApi.prefetchYtDlp", () => {
  it("invokes catalog_prefetch_yt_dlp with camelCase payload keys", async () => {
    invoke.mockClear();

    await catalogApi.prefetchYtDlp("vid123", "req-1", "hover");

    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("catalog_prefetch_yt_dlp", {
      videoId: "vid123",
      requestId: "req-1",
      source: "hover",
    });
  });

  it("sends null for omitted requestId/source to preserve IPC contract", async () => {
    invoke.mockClear();

    await catalogApi.prefetchYtDlp("vid456");

    expect(invoke).toHaveBeenCalledWith("catalog_prefetch_yt_dlp", {
      videoId: "vid456",
      requestId: null,
      source: null,
    });
  });
});
