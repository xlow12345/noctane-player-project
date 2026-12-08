import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, act, fireEvent, cleanup } from "@testing-library/react";
import { ArtworkCacheSection } from "@/components/settings/ArtworkCacheSection";

vi.mock("@/services/cacheApi", () => ({
  artworkCacheApi: {
    getStatus: vi.fn(),
    setLimit: vi.fn(),
    setUnlimited: vi.fn(),
    enforceLimit: vi.fn(),
  },
}));

import { artworkCacheApi } from "@/services/cacheApi";

const mockedArtworkCacheApi = vi.mocked(artworkCacheApi);

type ArtworkCacheStatus = {
  usageBytes: number;
  readyBlobCount: number;
  readyEntryCount: number;
  limitBytes: number | null;
  unlimited: boolean;
  defaultLimitBytes: number;
};

type EnforceArtworkCacheLimitResult = {
  entriesEvicted: number;
  bytesFreed: number;
  usageBytesBefore: number;
  usageBytesAfter: number;
  unlimited: boolean;
  limitBytes: number | null;
};

const makeStatus = (overrides: Partial<ArtworkCacheStatus> = {}): ArtworkCacheStatus => ({
  usageBytes: 0,
  readyBlobCount: 0,
  readyEntryCount: 0,
  limitBytes: null,
  unlimited: false,
  defaultLimitBytes: 2_147_483_648,
  ...overrides,
});

const makeEnforceResult = (overrides: Partial<EnforceArtworkCacheLimitResult> = {}): EnforceArtworkCacheLimitResult => ({
  entriesEvicted: 0,
  bytesFreed: 0,
  usageBytesBefore: 0,
  usageBytesAfter: 0,
  unlimited: false,
  limitBytes: null,
  ...overrides,
});

describe("ArtworkCacheSection", () => {
  beforeEach(() => {
    vi.mocked(artworkCacheApi.getStatus).mockReset();
    vi.mocked(artworkCacheApi.setLimit).mockReset();
    vi.mocked(artworkCacheApi.setUnlimited).mockReset();
    vi.mocked(artworkCacheApi.enforceLimit).mockReset();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("loads artwork cache status on mount", async () => {
    const status = makeStatus({
      usageBytes: 1_073_741_824,
      readyBlobCount: 5,
      readyEntryCount: 8,
      limitBytes: 2_147_483_648,
      unlimited: false,
    });
    mockedArtworkCacheApi.getStatus.mockResolvedValue(status);

    const { getByText } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(mockedArtworkCacheApi.getStatus).toHaveBeenCalledTimes(1);
    expect(getByText(/1 GB used/)).toBeInTheDocument();
  });

  it("displays loading state while fetching status", async () => {
    let resolveStatus: (value: ArtworkCacheStatus) => void = () => {};
    const statusPromise: Promise<ArtworkCacheStatus> = new Promise((resolve) => {
      resolveStatus = resolve;
    });
    mockedArtworkCacheApi.getStatus.mockReturnValue(statusPromise);

    const { getByText, queryByText } = render(<ArtworkCacheSection />);

    expect(getByText(/Loading artwork cache status…/)).toBeInTheDocument();

    await act(async () => {
      resolveStatus(makeStatus());
      await Promise.resolve();
    });

    expect(queryByText(/Loading artwork cache status…/)).not.toBeInTheDocument();
  });

  it("applies a custom GB limit", async () => {
    const status = makeStatus({
      usageBytes: 0,
      limitBytes: null,
      unlimited: false,
    });
    mockedArtworkCacheApi.getStatus.mockResolvedValue(status);
    mockedArtworkCacheApi.setLimit.mockResolvedValue(makeStatus({
      usageBytes: 0,
      limitBytes: 5_368_709_120,
      unlimited: false,
    }));
    mockedArtworkCacheApi.enforceLimit.mockResolvedValue(makeEnforceResult({
      usageBytesBefore: 0,
      usageBytesAfter: 0,
      entriesEvicted: 0,
      bytesFreed: 0,
    }));

    const { getByLabelText, getByRole } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    const limitInput = getByLabelText(/Cache limit \(GB\)/);
    fireEvent.change(limitInput, { target: { value: "5" } });

    const applyButton = getByRole("button", { name: /Apply limit/ });
    fireEvent.click(applyButton);

    await act(async () => {
      await Promise.resolve();
    });

    expect(mockedArtworkCacheApi.setLimit).toHaveBeenCalledWith(5_368_709_120);
    expect(mockedArtworkCacheApi.enforceLimit).toHaveBeenCalledTimes(1);
  });

  it("enables unlimited mode", async () => {
    const status = makeStatus({
      usageBytes: 0,
      limitBytes: 2_147_483_648,
      unlimited: false,
    });
    mockedArtworkCacheApi.getStatus.mockResolvedValue(status);
    mockedArtworkCacheApi.setUnlimited.mockResolvedValue(makeStatus({
      usageBytes: 0,
      limitBytes: null,
      unlimited: true,
    }));

    const { getByRole } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    const unlimitedCheckbox = getByRole("checkbox", { name: /Unlimited/ });
    fireEvent.click(unlimitedCheckbox);

    const applyButton = getByRole("button", { name: /Apply limit/ });
    fireEvent.click(applyButton);

    await act(async () => {
      await Promise.resolve();
    });

    expect(mockedArtworkCacheApi.setUnlimited).toHaveBeenCalledTimes(1);
  });

  it("enforces the configured limit", async () => {
    const status = makeStatus({
      usageBytes: 3_000_000_000,
      limitBytes: 2_147_483_648,
      unlimited: false,
    });
    mockedArtworkCacheApi.getStatus.mockResolvedValue(status);
    mockedArtworkCacheApi.enforceLimit.mockResolvedValue(makeEnforceResult({
      usageBytesBefore: 3_000_000_000,
      usageBytesAfter: 1_500_000_000,
      entriesEvicted: 3,
      bytesFreed: 1_500_000_000,
    }));

    const { getByRole } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    const enforceButton = getByRole("button", { name: /Enforce limit/ });
    fireEvent.click(enforceButton);

    await act(async () => {
      await Promise.resolve();
    });

    expect(mockedArtworkCacheApi.enforceLimit).toHaveBeenCalledTimes(1);
  });

  it("shows error when backend getStatus fails", async () => {
    mockedArtworkCacheApi.getStatus.mockRejectedValue(new Error("Backend unavailable"));

    const { getByText } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(getByText(/Artwork cache status error:/)).toBeInTheDocument();
  });

  it("shows notice when setLimit fails", async () => {
    const status = makeStatus({
      usageBytes: 0,
      limitBytes: null,
      unlimited: false,
    });
    mockedArtworkCacheApi.getStatus.mockResolvedValue(status);
    mockedArtworkCacheApi.setLimit.mockRejectedValue(new Error("Invalid limit"));

    const { getByLabelText, getByRole, getByText } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    const limitInput = getByLabelText(/Cache limit \(GB\)/);
    fireEvent.change(limitInput, { target: { value: "5" } });

    const applyButton = getByRole("button", { name: /Apply limit/ });
    fireEvent.click(applyButton);

    await act(async () => {
      await Promise.resolve();
    });

    expect(getByText(/Invalid limit/)).toBeInTheDocument();
  });

  it("refreshes status after applying limit", async () => {
    const initialStatus = makeStatus({
      usageBytes: 0,
      limitBytes: null,
      unlimited: false,
    });
    const updatedStatus = makeStatus({
      usageBytes: 0,
      limitBytes: 5_368_709_120,
      unlimited: false,
    });
    mockedArtworkCacheApi.getStatus
      .mockResolvedValueOnce(initialStatus)
      .mockResolvedValueOnce(updatedStatus);
    mockedArtworkCacheApi.setLimit.mockResolvedValue(updatedStatus);
    mockedArtworkCacheApi.enforceLimit.mockResolvedValue(makeEnforceResult());

    const { getByLabelText, getByRole } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    const limitInput = getByLabelText(/Cache limit \(GB\)/);
    fireEvent.change(limitInput, { target: { value: "5" } });

    const applyButton = getByRole("button", { name: /Apply limit/ });
    fireEvent.click(applyButton);

    await act(async () => {
      await Promise.resolve();
    });

    expect(mockedArtworkCacheApi.getStatus).toHaveBeenCalledTimes(2);
  });

  it("displays Unlimited when unlimited mode is enabled", async () => {
    const status = makeStatus({
      usageBytes: 500_000_000,
      limitBytes: null,
      unlimited: true,
    });
    mockedArtworkCacheApi.getStatus.mockResolvedValue(status);

    const { getByRole } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(getByRole("checkbox", { name: /Unlimited/ })).toBeChecked();
  });

  it("shows busy state while applying limit", async () => {
    let resolveSetLimit: (value: ArtworkCacheStatus) => void = () => {};
    const setLimitPromise: Promise<ArtworkCacheStatus> = new Promise((resolve) => {
      resolveSetLimit = resolve;
    });
    const status = makeStatus({
      usageBytes: 0,
      limitBytes: null,
      unlimited: false,
    });
    mockedArtworkCacheApi.getStatus.mockResolvedValue(status);
    mockedArtworkCacheApi.setLimit.mockReturnValue(setLimitPromise);

    const { getByLabelText, getByRole } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    const limitInput = getByLabelText(/Cache limit \(GB\)/);
    fireEvent.change(limitInput, { target: { value: "5" } });

    const applyButton = getByRole("button", { name: /Apply limit/ });
    fireEvent.click(applyButton);

    expect(getByRole("button", { name: /Apply limit/ })).toBeDisabled();

    await act(async () => {
      resolveSetLimit(makeStatus({
        usageBytes: 0,
        limitBytes: 5_368_709_120,
        unlimited: false,
      }));
      await Promise.resolve();
    });

    expect(getByRole("button", { name: /Apply limit/ })).not.toBeDisabled();
  });

  it("shows notice when enforce limit evicts entries", async () => {
    const status = makeStatus({
      usageBytes: 3_000_000_000,
      limitBytes: 2_147_483_648,
      unlimited: false,
    });
    mockedArtworkCacheApi.getStatus.mockResolvedValue(status);
    mockedArtworkCacheApi.enforceLimit.mockResolvedValue(makeEnforceResult({
      usageBytesBefore: 3_000_000_000,
      usageBytesAfter: 1_500_000_000,
      entriesEvicted: 1,
      bytesFreed: 1_500_000_000,
    }));

    const { getByRole, getByText } = render(<ArtworkCacheSection />);

    await act(async () => {
      await Promise.resolve();
    });

    const enforceButton = getByRole("button", { name: /Enforce limit/ });
    fireEvent.click(enforceButton);

    await act(async () => {
      await Promise.resolve();
    });

    expect(getByText(/entry/)).toBeInTheDocument();
  });
});
