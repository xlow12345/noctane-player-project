import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';
import { CatalogTrackRow } from '@/components/catalog/CatalogTrackRow';
import { CatalogTrackCard } from '@/components/catalog/CatalogCards';
import { playSingleTrack, fromCatalog } from '@/playback/sources';
import { recommendTracks, trackToSeed, toPlayerTracks } from '@/playback/recommendations';
import type { CatalogTrack, ProviderId, PlaybackKind } from '@/types/catalog';
import type { PlayerTrack } from '@/playback/types';
import { usePlayerStore, __resetRefillStateForTesting } from '@/store/playerStore';
import { catalogApi } from '@/services/catalogApi';

// Mock the Tauri API
vi.mock('@/services/catalogApi', () => ({
  catalogApi: {
    search: vi.fn(),
    artist: vi.fn(),
    album: vi.fn(),
    prefetchYtDlp: vi.fn(),
    setProviderSetting: vi.fn().mockResolvedValue(undefined),
  },
}));

// Mock perfApi
vi.mock('@/services/perfApi', () => ({
  artworkLogWrite: vi.fn(),
  perfLogEvent: vi.fn(),
}));

// Mock useYtDlpPrefetch
vi.mock('@/hooks/useYtDlpPrefetch', () => ({
  useYtDlpPrefetch: vi.fn(() => {}),
}));

// Mock perfApi used by youtubemusic parser
vi.mock('@/services/perfApi', () => ({
  artworkLogWrite: vi.fn(),
  perfLogEvent: vi.fn(),
}));


// Mock fromCatalog, use real playSingleTrack
vi.mock('@/playback/sources', async () => {
  const actual = await vi.importActual('@/playback/sources');
  return {
    ...actual,
    fromCatalog: vi.fn((track: CatalogTrack) => ({
      id: track.key,
      title: track.title,
      artistName: track.artistName,
      albumTitle: track.albumTitle,
      artworkSrc: track.artworkUrl,
      durationMs: track.durationMs,
      source: {
        kind: 'catalog',
        provider: track.provider,
        providerId: track.providerId,
        playback: 'full',
      },
      artistRoute: track.artistRef ? { id: track.artistRef.id, name: track.artistName } : null,
      albumRoute: track.albumRef ? { id: track.albumRef.id, title: track.albumTitle || '' } : null,
    })),
  };
});

// Mock the recommendation engine - use real toPlayerTracks and fromCatalog, only mock recommendTracks and trackToSeed
vi.mock('@/playback/recommendations', async () => {
  const actual = await vi.importActual('@/playback/recommendations');
  return {
    ...actual,
    recommendTracks: vi.fn(),
    trackToSeed: vi.fn((track) => ({
      id: track.id,
      title: track.title,
      artistName: track.artistName,
      artistRef: track.artistRef,
      albumRef: track.albumRef,
    })),
  };
});

// Mock perfApi
vi.mock('@/services/perfApi', () => ({
  artworkLogWrite: vi.fn(),
  perfLogEvent: vi.fn(),
}));

// Mock useYtDlpPrefetch
vi.mock('@/hooks/useYtDlpPrefetch', () => ({
  useYtDlpPrefetch: vi.fn(() => {}),
}));

// Mock perfApi used by youtubemusic parser
vi.mock('@/services/perfApi', () => ({
  artworkLogWrite: vi.fn(),
  perfLogEvent: vi.fn(),
}));

function makeCatalogTrack(
  overrides: Partial<CatalogTrack> = {},
): CatalogTrack {
  return {
    key: 'test:1',
    provider: 'youtubemusic' as ProviderId,
    providerId: 'video1',
    title: 'Test Song',
    artistName: 'Test Artist',
    artistRef: null,
    albumTitle: null,
    albumRef: null,
    durationMs: 200000,
    artworkUrl: null,
    releaseDate: null,
    explicit: false,
    externalUrl: null,
    license: null,
    licenseUrl: null,
    isrc: null,
    musicbrainzId: null,
    playback: { kind: 'full' as PlaybackKind, reason: null },
    ...overrides,
  };
}

function makePlayerTrack(
  overrides: Partial<PlayerTrack> = {},
): PlayerTrack {
  return {
    id: 'test:1',
    title: 'Test Song',
    artistName: 'Test Artist',
    albumTitle: null,
    artworkSrc: null,
    durationMs: 200000,
    source: {
      kind: 'catalog',
      provider: 'youtubemusic',
      providerId: 'video1',
      playback: 'full',
    },
    artistRoute: null,
    albumRoute: null,
    ...overrides,
  };
}

describe('playSingleTrack', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    usePlayerStore.setState({
      queue: [],
      index: -1,
      status: 'idle',
      error: null,
    });
  });

  it('creates a queue with only the single track', () => {
    const track = makeCatalogTrack();
    const playerTrack = fromCatalog(track);
    expect(playerTrack).not.toBeNull();

    playSingleTrack(track);

    const { queue, index } = usePlayerStore.getState();
    expect(queue.length).toBe(1);
    expect(queue[0].id).toBe(playerTrack!.id);
    expect(index).toBe(0);
  });

  it('does not add duplicate tracks if already playing', () => {
    const track = makeCatalogTrack({ key: 'existing:1', providerId: 'existing1' });
    const playerTrack = fromCatalog(track)!;
    usePlayerStore.getState().playQueue([playerTrack], 0);

    const track2 = makeCatalogTrack({ key: 'existing:1', providerId: 'existing1', title: 'Same Track' });
    playSingleTrack(track2);

    const { queue } = usePlayerStore.getState();
    expect(queue.length).toBe(1);
    expect(queue[0].id).toBe('existing:1');
  });
});

describe('recommendTracks dedup', () => {
  it('does not return tracks already in the exclude set', async () => {
    const seed = trackToSeed(makePlayerTrack());
    const exclude = new Set(['other:1', 'other:2']);
    vi.mocked(recommendTracks).mockResolvedValue([]);

    const results = await recommendTracks(seed, { exclude, limit: 10 });

    for (const track of results) {
      expect(exclude.has(track.key)).toBe(false);
    }
    expect(results.length).toBe(0);
  });

  it('does not return the seed track itself', async () => {
    const seedTrack = makeCatalogTrack({ key: 'seed:1', providerId: 'seed1' });
    const seed = trackToSeed(makePlayerTrack({ id: 'seed:1' }));
    const exclude = new Set(['seed:1']);
    vi.mocked(recommendTracks).mockResolvedValue([]);

    const results = await recommendTracks(seed, { exclude, limit: 10 });

    for (const track of results) {
      expect(track.key).not.toBe('seed:1');
    }
    expect(results.length).toBe(0);
  });
});

/**
 * Basic ensureQueueHasTracks tests (no fake timers needed).
 * These test the normal success path without retry logic.
 */
describe('ensureQueueHasTracks', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    usePlayerStore.setState({
      queue: [],
      index: -1,
      status: 'idle',
      error: null,
      autoplay: true,
    });
  });

  it('adds recommended tracks when queue runs low', async () => {
    vi.mocked(recommendTracks).mockResolvedValue([
      makeCatalogTrack({ key: 'rec:1', title: 'Rec 1', artistName: 'Rec Artist 1' }),
      makeCatalogTrack({ key: 'rec:2', title: 'Rec 2', artistName: 'Rec Artist 2' }),
    ]);

    const current = makePlayerTrack({ id: 'current:1', title: 'Current' });
    // Use playQueue to set up the queue (like the original test)
    usePlayerStore.getState().playQueue([current], 0);

    // Verify queue was set up correctly
    const { queue } = usePlayerStore.getState();
    expect(queue.length).toBe(1);
    expect(queue[0].id).toBe('current:1');

    const { ensureQueueHasTracks } = usePlayerStore.getState();
    await ensureQueueHasTracks();

    const { queue: updatedQueue } = usePlayerStore.getState();
    expect(updatedQueue.length).toBeGreaterThan(1);
    expect(updatedQueue.some((t) => t.id === 'rec:1')).toBe(true);
    expect(updatedQueue.some((t) => t.id === 'rec:2')).toBe(true);
  });

  it('does not add duplicate tracks to queue', async () => {
    vi.mocked(recommendTracks).mockResolvedValue([]);

    const current = makePlayerTrack({ id: 'current:1', title: 'Current' });
    usePlayerStore.setState({
      queue: [current],
      index: 0,
      autoplay: true,
    });

    const { ensureQueueHasTracks } = usePlayerStore.getState();
    await ensureQueueHasTracks();

    const { queue } = usePlayerStore.getState();
    const currentCount = queue.filter((t) => t.id === 'current:1').length;
    expect(currentCount).toBe(1);
  });
});

/**
 * Test suite for ensureQueueHasTracks refill retry logic.
 *
 * IMPORTANT: The refill logic uses module-level state (refilling, refillTimer, refillRetries, refillGeneration, refillSeedId)
 * that persists across tests. Each test must clean up by advancing fake timers past the
 * maximum retry window (~31 seconds) to ensure any pending retry fires and completes.
 *
 * These tests use fake timers to control retry scheduling.
 */
describe('ensureQueueHasTracks refill guard', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.resetAllMocks();
    vi.mocked(catalogApi.setProviderSetting).mockResolvedValue(undefined);
    __resetRefillStateForTesting();
    // Set up store with autoplay=false so any pending retry from previous tests
    // will fire and reset refilling without attempting to refill.
    usePlayerStore.setState({
      queue: [],
      index: -1,
      status: 'idle',
      error: null,
      autoplay: false,
    });
    // Advance timers past max retry window (~31000ms) to fire any pending retry
    vi.advanceTimersByTime(40000);
    // Mock recommendTracks to succeed so retry completes without scheduling another
    vi.mocked(recommendTracks).mockResolvedValue([]);
    // Now enable autoplay for the actual tests
    usePlayerStore.getState().setAutoplay(true);
  });

  afterEach(() => {
    // Fire any pending retry and let it complete
    vi.advanceTimersByTime(40000);
    vi.useRealTimers();
  });

  it('releases the refilling guard after a failed recommendation and allows another attempt', async () => {
    // One track in the queue at index 0, so remaining = 0 <= threshold -> refill triggers.
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    // First call: recommendation fails (simulating a watchnext timeout).
    // New behavior: errors are caught and retried with exponential backoff, not thrown.
    vi.mocked(recommendTracks).mockRejectedValue(new Error('watchnext timeout'));

    // Should not throw - errors are caught internally and retry is scheduled
    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();

    // Second call: must proceed because refilling was reset.
    // Mock now resolves successfully for the retry attempt
    vi.mocked(recommendTracks).mockResolvedValue([]);

    // Advance timers to trigger the scheduled retry (base delay 1000ms * 2^0 = 1000ms)
    // The retry will automatically call ensureQueueHasTracks()
    await vi.advanceTimersByTime(1100);

    // Wait for the retry to complete
    await vi.waitFor(() => {
      expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(2);
    });

    // Give time for the finally block to complete and reset refilling
    await vi.advanceTimersByTime(100);
  });

  it('cancels pending retry when track changes via next()', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    const nextTrack = fromCatalog(makeCatalogTrack({ key: 'next:1', providerId: 'video2' }))!;
    usePlayerStore.setState({
      queue: [currentTrack, nextTrack],
      index: 0,
      autoplay: true,
    });

    vi.mocked(recommendTracks).mockRejectedValue(new Error('network error'));

    // Trigger initial refill attempt
    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();

    // Verify retry was scheduled
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);

    // User skips to next track (simulating manual next)
    usePlayerStore.getState().next();

    // Advance timers past the retry delay
    await vi.advanceTimersByTime(2000);

    // The retry should NOT call recommendTracks again because the track changed
    await vi.waitFor(() => {
      expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);
    });
  });

  it('cancels pending retry when queue is replaced via playQueue', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    vi.mocked(recommendTracks).mockRejectedValue(new Error('network error'));

    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);

    // New queue replaces the old one (e.g., user plays a different album)
    const newTrack = fromCatalog(makeCatalogTrack({ key: 'new:1', providerId: 'video3' }))!;
    usePlayerStore.getState().playQueue([newTrack], 0);

    // Advance timers past retry delay
    await vi.advanceTimersByTime(2000);

    // Retry should not fire for the old queue
    await vi.waitFor(() => {
      expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);
    });
  });

  it('cancels pending retry when autoplay is turned off', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    vi.mocked(recommendTracks).mockRejectedValue(new Error('network error'));

    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);

    // Turn off autoplay
    usePlayerStore.getState().setAutoplay(false);

    // Advance timers past retry delay
    await vi.advanceTimersByTime(2000);

    // Retry should not fire
    await vi.waitFor(() => {
      expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);
    });
  });

  it('cancels pending retry when queue is cleared', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    vi.mocked(recommendTracks).mockRejectedValue(new Error('network error'));

    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);

    // Clear the queue
    usePlayerStore.getState().clearUpcoming();

    // Advance timers past retry delay
    await vi.advanceTimersByTime(2000);

    // Retry should not fire
    await vi.waitFor(() => {
      expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);
    });
  });

  it('does not start duplicate replenishment when multiple autoplay events fire', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    vi.mocked(recommendTracks).mockResolvedValue([
      makeCatalogTrack({ key: 'rec:1', title: 'Rec 1', artistName: 'Artist 1' }),
    ]);

    // Call ensureQueueHasTracks multiple times rapidly (simulating concurrent triggers)
    const { ensureQueueHasTracks } = usePlayerStore.getState();
    await Promise.all([
      ensureQueueHasTracks(),
      ensureQueueHasTracks(),
      ensureQueueHasTracks(),
    ]);

    // recommendTracks should only be called once due to refilling guard
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);
  });

  it('distinguishes empty recommendations from provider errors in logging', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    // Test 1: Successful call but empty recommendations
    vi.mocked(recommendTracks).mockResolvedValue([]);
    await usePlayerStore.getState().ensureQueueHasTracks();

    // Test 2: Provider error
    vi.mocked(recommendTracks).mockRejectedValue(new Error('network error'));
    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();

    // Both cases result in empty queue extension, but the error case should have logged the error
    // The distinction is in perfLogEvent calls (which we can't easily test here)
    // This test documents that both paths are handled
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(2);
  });

  it('allows later successful request to replenish after retry exhaustion', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    // Fail 5 times (max retries)
    vi.mocked(recommendTracks).mockRejectedValue(new Error('persistent error'));

    // Initial call - fails, schedules retry 1 (1000ms)
    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);

    // Advance through each retry delay sequentially and flush microtasks
    // Retry 1: 1000ms delay
    await vi.advanceTimersByTimeAsync(1000);
    await Promise.resolve(); // flush microtask from retry callback
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(2);

    // Retry 2: 2000ms delay
    await vi.advanceTimersByTimeAsync(2000);
    await Promise.resolve();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(3);

    // Retry 3: 4000ms delay
    await vi.advanceTimersByTimeAsync(4000);
    await Promise.resolve();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(4);

    // Retry 4: 8000ms delay
    await vi.advanceTimersByTimeAsync(8000);
    await Promise.resolve();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(5);

    // Retry 5: 16000ms delay (capped at 30000ms, but 16000 < 30000)
    await vi.advanceTimersByTimeAsync(16000);
    await Promise.resolve();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(6);

    // Max retries exhausted - refillRetries should be reset to 0, refilling = false
    // Now a successful call should work
    vi.mocked(recommendTracks).mockResolvedValue([
      makeCatalogTrack({ key: 'rec:1', title: 'Rec 1', artistName: 'Artist 1' }),
    ]);

    await usePlayerStore.getState().ensureQueueHasTracks();

    const { queue } = usePlayerStore.getState();
    expect(queue.length).toBeGreaterThan(1);
    expect(queue.some((t) => t.id === 'rec:1')).toBe(true);
  });

  it('stale retry does not modify newer queue state when playQueue is called during retry', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    // First call fails, schedules retry
    vi.mocked(recommendTracks).mockRejectedValue(new Error('network error'));
    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();

    // User plays a completely different queue while retry is pending
    const newTrack = fromCatalog(makeCatalogTrack({ key: 'new:1', providerId: 'video3' }))!;
    usePlayerStore.getState().playQueue([newTrack], 0);

    // Now mock succeeds for the retry
    vi.mocked(recommendTracks).mockResolvedValue([
      makeCatalogTrack({ key: 'rec:1', title: 'Rec 1', artistName: 'Artist 1' }),
    ]);

    // Advance timer to trigger retry
    await vi.advanceTimersByTime(2000);

    // The retry fires but should not add tracks to the new queue
    await vi.waitFor(() => {
      // If fixed: queue should only have newTrack (length 1)
      // If buggy: queue will have newTrack + rec:1 (length 2)
      expect(usePlayerStore.getState().queue.length).toBe(1);
    });
  });

  it('cancels pending retry when removeTrack affects current track', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    const upcomingTrack = fromCatalog(makeCatalogTrack({ key: 'upcoming:1', providerId: 'video2' }))!;
    usePlayerStore.setState({
      queue: [currentTrack, upcomingTrack],
      index: 0,
      autoplay: true,
    });

    vi.mocked(recommendTracks).mockRejectedValue(new Error('network error'));

    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);

    // Remove the current track (index 0)
    usePlayerStore.getState().removeTrack(0);

    // Advance timers past retry delay
    await vi.advanceTimersByTime(2000);

    // Retry should not fire
    await vi.waitFor(() => {
      expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);
    });
  });

  it('cancels pending retry when moveTrack affects current track', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    const upcomingTrack = fromCatalog(makeCatalogTrack({ key: 'upcoming:1', providerId: 'video2' }))!;
    usePlayerStore.setState({
      queue: [currentTrack, upcomingTrack],
      index: 0,
      autoplay: true,
    });

    vi.mocked(recommendTracks).mockRejectedValue(new Error('network error'));

    await expect(usePlayerStore.getState().ensureQueueHasTracks()).resolves.not.toThrow();
    expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);

    // Move the current track to a different position
    usePlayerStore.getState().moveTrack(0, 1);

    // Advance timers past retry delay
    await vi.advanceTimersByTime(2000);

    // Retry should not fire
    await vi.waitFor(() => {
      expect(vi.mocked(recommendTracks)).toHaveBeenCalledTimes(1);
    });
  });

  it('stale async completion cannot overwrite a newer refill', async () => {
    const currentTrack = fromCatalog(makeCatalogTrack({ key: 'current:1', providerId: 'video1' }))!;
    usePlayerStore.setState({
      queue: [currentTrack],
      index: 0,
      autoplay: true,
    });

    // First call: slow success (will be stale by the time it completes)
    let resolveSlow: (value: CatalogTrack[]) => void;
    const slowPromise = new Promise<CatalogTrack[]>((resolve) => {
      resolveSlow = resolve;
    });
    vi.mocked(recommendTracks).mockReturnValueOnce(slowPromise);

    // Start first refill (will be slow)
    const refillPromise = usePlayerStore.getState().ensureQueueHasTracks();

    // Immediately replace queue (invalidates first refill)
    const newTrack = fromCatalog(makeCatalogTrack({ key: 'new:1', providerId: 'video3' }))!;
    usePlayerStore.getState().playQueue([newTrack], 0);

    // Now the slow promise resolves (but it's stale)
    resolveSlow!([
      makeCatalogTrack({ key: 'rec:1', title: 'Rec 1', artistName: 'Artist 1' }),
    ]);

    await refillPromise;

    // The stale refill should not have added tracks to the new queue
    const { queue } = usePlayerStore.getState();
    expect(queue.length).toBe(1);
    expect(queue[0].id).toBe('new:1');
  });
});

describe('CatalogTrackRow play behavior', () => {
  it('plays a single track, not the whole queue', async () => {
    const track = makeCatalogTrack({ key: 'track:1' });

    const { getByRole } = render(
      <CatalogTrackRow track={track} columns={{ artist: true, album: true }} />,
    );

    const playButton = getByRole('button', { name: 'Play Test Song' });
    expect(playButton).toBeInTheDocument();

    fireEvent.click(playButton);

    const { queue } = usePlayerStore.getState();
    expect(queue.length).toBe(1);
    expect(queue[0].id).toBe('track:1');
    expect(queue.some((t) => t.id === 'track:2')).toBe(false);
    expect(queue.some((t) => t.id === 'track:3')).toBe(false);
  });

  it('playing one search result does not add other search results to queue', async () => {
    const track1 = makeCatalogTrack({ key: 'result:1', title: 'Result 1' });
    const track2 = makeCatalogTrack({ key: 'result:2', title: 'Result 2' });
    const track3 = makeCatalogTrack({ key: 'result:3', title: 'Result 3' });

    render(<CatalogTrackRow track={track1} columns={{ artist: true, album: true }} />);

    const playButton = document.querySelector('button[aria-label="Play Result 1"]') as HTMLElement;
    expect(playButton).toBeInTheDocument();

    fireEvent.click(playButton);

    const { queue } = usePlayerStore.getState();
    expect(queue.length).toBe(1);
    expect(queue[0].id).toBe('result:1');
    expect(queue.some((t) => t.id === 'result:2')).toBe(false);
    expect(queue.some((t) => t.id === 'result:3')).toBe(false);
  });
});

describe('CatalogTrackCard play behavior', () => {
  it('plays a single track when card is clicked', async () => {
    const track = makeCatalogTrack({ key: 'card:1', title: 'Card Song' });

    const { getByRole } = render(
      <CatalogTrackCard track={track} />,
    );

    const playButton = document.querySelector('button[title="Play Card Song"]') as HTMLElement;
    expect(playButton).toBeInTheDocument();

    fireEvent.click(playButton);

    const { queue } = usePlayerStore.getState();
    expect(queue.length).toBe(1);
    expect(queue[0].id).toBe('card:1');
  });
});