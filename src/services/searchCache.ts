import type { SearchResults } from "@/types/catalog";

/**
 * In-memory cache of recent search results. Repeated searches for the same
 * query are served instantly from cache while a background refresh runs.
 *
 * Entries are evicted after 5 minutes so memory stays bounded.
 */
export class SearchCache {
  private entries = new Map<string, { results: SearchResults; at: number }>();
  private readonly ttl = 5 * 60 * 1000;

  get(query: string): SearchResults | null {
    const key = query.trim().toLowerCase();
    const entry = this.entries.get(key);
    if (!entry) return null;
    if (Date.now() - entry.at > this.ttl) {
      this.entries.delete(key);
      return null;
    }
    return entry.results;
  }

  set(query: string, results: SearchResults) {
    const key = query.trim().toLowerCase();
    this.entries.set(key, { results, at: Date.now() });
    // Bound the cache size.
    if (this.entries.size > 50) {
      const oldest = this.entries.keys().next().value;
      if (oldest !== undefined) this.entries.delete(oldest);
    }
  }

  has(query: string): boolean {
    return this.get(query) !== null;
  }

  clear() {
    this.entries.clear();
  }
}

export const searchCache = new SearchCache();
