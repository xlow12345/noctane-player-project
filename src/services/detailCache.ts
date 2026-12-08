/**
 * In-memory cache for catalog detail pages (artist, album). When the user
 * navigates away from a detail page and back, the cached data is shown
 * instantly while a background refresh runs.
 *
 * Entries are evicted after 10 minutes so memory stays bounded.
 */
export class DetailCache {
  private entries = new Map<string, { data: unknown; at: number }>();
  private readonly ttl = 10 * 60 * 1000;

  get<T>(key: string): T | null {
    const entry = this.entries.get(key);
    if (!entry) return null;
    if (Date.now() - entry.at > this.ttl) {
      this.entries.delete(key);
      return null;
    }
    return entry.data as T;
  }

  set(key: string, data: unknown) {
    this.entries.set(key, { data, at: Date.now() });
    if (this.entries.size > 100) {
      const oldest = this.entries.keys().next().value;
      if (oldest !== undefined) this.entries.delete(oldest);
    }
  }

  clear() {
    this.entries.clear();
  }
}

export const detailCache = new DetailCache();
