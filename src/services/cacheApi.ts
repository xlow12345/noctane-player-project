import { invoke } from "@tauri-apps/api/core";

export interface CacheStatus {
  usageBytes: number;
  readyTrackCount: number;
  limitBytes: number | null;
  unlimited: boolean;
  defaultLimitBytes: number;
}

export interface ClearCacheResult {
  entriesRemoved: number;
  bytesRemoved: number;
  entriesProtected: number;
  entriesFailed: number;
}

export interface EnforceCacheLimitResult {
  entriesEvicted: number;
  bytesFreed: number;
  usageBytesBefore: number;
  usageBytesAfter: number;
  unlimited: boolean;
  limitBytes: number | null;
}

export interface ArtworkCacheStatus {
  usageBytes: number;
  readyBlobCount: number;
  readyEntryCount: number;
  limitBytes: number | null;
  unlimited: boolean;
  defaultLimitBytes: number;
}

export interface EnforceArtworkCacheLimitResult {
  entriesEvicted: number;
  bytesFreed: number;
  usageBytesBefore: number;
  usageBytesAfter: number;
  unlimited: boolean;
  limitBytes: number | null;
}

export const cacheApi = {
  getStatus: () => invoke<CacheStatus>("cache_get_status"),
  setLimit: (bytes: number) =>
    invoke<CacheStatus>("cache_set_limit", { request: { bytes, unlimited: false } }),
  setUnlimited: () =>
    invoke<CacheStatus>("cache_set_limit", { request: { unlimited: true } }),
  clear: () => invoke<ClearCacheResult>("cache_clear"),
  enforceLimit: () => invoke<EnforceCacheLimitResult>("cache_enforce_limit"),
};

export interface AcquireLeaseDto {
  artwork: ResolvedArtworkDto;
  lease_id: string | null;
}

export interface ReleaseLeaseDto {
  released: boolean;
}

export interface HeartbeatLeaseDto {
  ok: boolean;
}

export interface ResolvedArtworkDto {
  kind: string; // "Local" | "Remote" | "Unavailable"
  path: string | null;
  url: string | null;
  content_hash: string | null;
}

export const artworkCacheApi = {
  getStatus: () => invoke<ArtworkCacheStatus>("artwork_cache_get_status"),
  setLimit: (bytes: number) =>
    invoke<ArtworkCacheStatus>("artwork_cache_set_limit", { request: { bytes, unlimited: false } }),
  setUnlimited: () =>
    invoke<ArtworkCacheStatus>("artwork_cache_set_limit", { request: { unlimited: true } }),
  enforceLimit: () => invoke<EnforceArtworkCacheLimitResult>("artwork_cache_enforce_limit"),
  acquireLease: (cacheKey: string, provider: string, sourceUrl: string | null) =>
    invoke<AcquireLeaseDto>("artwork_cache_acquire_lease", {
      request: { cache_key: cacheKey, provider, source_url: sourceUrl },
    }),
  releaseLease: (leaseId: string) =>
    invoke<ReleaseLeaseDto>("artwork_cache_release_lease", { request: { lease_id: leaseId } }),
  heartbeatLease: (leaseId: string) =>
    invoke<HeartbeatLeaseDto>("artwork_cache_heartbeat_lease", { request: { lease_id: leaseId } }),
};
