import { useCallback, useEffect, useState } from "react";
import { Database, Image, Loader2, Save } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { artworkCacheApi, type ArtworkCacheStatus, type EnforceArtworkCacheLimitResult } from "@/services/cacheApi";
import { errorMessage } from "@/services/libraryApi";
import { cn } from "@/utils/cn";

const BYTES_PER_GB = 1024 * 1024 * 1024;

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) {
    value /= 1024;
    i++;
  }
  const digits = i === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits).replace(/\.0+$/, "")} ${units[i]}`;
}

function formatLimit(status: {
  unlimited: boolean;
  limitBytes: number | null;
  defaultLimitBytes: number;
}): string {
  if (status.unlimited) return "Unlimited";
  const bytes = status.limitBytes ?? status.defaultLimitBytes;
  return formatBytes(bytes);
}

function limitInputFromStatus(status: {
  unlimited: boolean;
  limitBytes: number | null;
  defaultLimitBytes: number;
}): string {
  const bytes = status.unlimited ? status.defaultLimitBytes : (status.limitBytes ?? status.defaultLimitBytes);
  const gb = bytes / BYTES_PER_GB;
  const rounded = Math.round(gb * 100) / 100;
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(2).replace(/\.?0+$/, "");
}

export function ArtworkCacheSection() {
  const [status, setStatus] = useState<ArtworkCacheStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<null | "saveLimit" | "setUnlimited" | "enforce">(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null);
  const [limitGb, setLimitGb] = useState("2");
  const [unlimited, setUnlimited] = useState(false);

  const syncForm = useCallback((s: ArtworkCacheStatus) => {
    setStatus(s);
    setUnlimited(s.unlimited);
    setLimitGb(limitInputFromStatus(s));
  }, []);

  const loadStatus = useCallback(async (initial = false) => {
    if (initial) setLoading(true);
    try {
      const s = await artworkCacheApi.getStatus();
      syncForm(s);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      if (initial) setLoading(false);
    }
  }, [syncForm]);

  useEffect(() => {
    void loadStatus(true);
  }, [loadStatus]);

  const run = async <T,>(
    action: "saveLimit" | "setUnlimited" | "enforce",
    job: () => Promise<T>,
    onSuccess: (result: T) => Promise<void> | void,
  ) => {
    if (busy) return;
    setBusy(action);
    setNotice(null);
    try {
      const result = await job();
      await onSuccess(result);
      setError(null);
    } catch (e) {
      setNotice({ ok: false, text: errorMessage(e) });
    } finally {
      setBusy(null);
    }
  };

  const applyLimit = async () => {
    if (busy) return;
    if (unlimited) {
      await run("setUnlimited", () => artworkCacheApi.setUnlimited(), async () => {
        const refreshed = await artworkCacheApi.getStatus();
        syncForm(refreshed);
        setNotice({ ok: true, text: "Artwork cache set to Unlimited. Size-based eviction is disabled." });
      });
      return;
    }
    const gb = Number.parseFloat(limitGb);
    if (!Number.isFinite(gb) || gb <= 0) {
      setNotice({ ok: false, text: "Enter a finite cache limit greater than 0 GB, or enable Unlimited." });
      return;
    }
    const bytes = Math.max(1, Math.round(gb * BYTES_PER_GB));
    await run("saveLimit", () => artworkCacheApi.setLimit(bytes), async () => {
      let enforced: EnforceArtworkCacheLimitResult | null = null;
      try {
        enforced = await artworkCacheApi.enforceLimit();
      } catch {
        // Limit was saved; refresh status.
      }
      const refreshed = await artworkCacheApi.getStatus();
      syncForm(refreshed);
      if (enforced && enforced.entriesEvicted > 0) {
        setNotice({ ok: true, text: `Artwork cache limit set to ${formatBytes(bytes)}. Evicted ${enforced.entriesEvicted} eligible entr${enforced.entriesEvicted === 1 ? "y" : "ies"} (${formatBytes(enforced.bytesFreed)} freed).` });
      } else {
        setNotice({ ok: true, text: `Artwork cache limit set to ${formatBytes(bytes)}.` });
      }
    });
  };

  const enforceLimit = async () => {
    if (busy) return;
    await run("enforce", () => artworkCacheApi.enforceLimit(), async (result: EnforceArtworkCacheLimitResult) => {
      const refreshed = await artworkCacheApi.getStatus();
      syncForm(refreshed);
      if (result.unlimited) {
        setNotice({ ok: true, text: "Unlimited mode: size-based eviction is disabled." });
      } else if (result.entriesEvicted > 0) {
        setNotice({ ok: true, text: `Evicted ${result.entriesEvicted} eligible entr${result.entriesEvicted === 1 ? "y" : "ies"} (${formatBytes(result.bytesFreed)} freed).` });
      } else {
        setNotice({ ok: true, text: "Artwork cache is within the configured limit." });
      }
    });
  };

  const usageBytes = status?.usageBytes ?? 0;
  const defaultLimitBytes = status?.defaultLimitBytes ?? 2 * BYTES_PER_GB;
  const configuredLimitBytes = status?.unlimited ? null : (status?.limitBytes ?? defaultLimitBytes);
  const usageRatio = configuredLimitBytes && configuredLimitBytes > 0
    ? Math.min(1, usageBytes / configuredLimitBytes)
    : Math.min(1, usageBytes / Math.max(defaultLimitBytes, 1));
  const barWidth = status?.unlimited ? (usageBytes > 0 ? Math.max(0.08, Math.min(1, usageBytes / Math.max(defaultLimitBytes, 1))) : 0) : usageRatio;

  return (
    <div className="mb-8 rounded-lg bg-elevated p-4">
      <div className="mb-3 flex items-center gap-3">
        <Image className="h-5 w-5" />
        <span className="font-medium">Artwork Cache</span>
        {status && <span className="ml-auto text-xs text-fg-faint">{status.readyEntryCount} entr{status.readyEntryCount === 1 ? "y" : "ies"} · {status.readyBlobCount} blob{status.readyBlobCount === 1 ? "" : "s"}</span>}
      </div>
      <p className="mb-4 text-sm text-fg-dim">
        Persistent artwork cache for online catalog images. Cached artwork is content-addressed and deduplicated across entities. No remote images are downloaded unless explicitly configured.
      </p>

      {loading && !status && <p className="flex items-center gap-2 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" /> Loading artwork cache status…</p>}

      {status && (
        <>
          <div className="space-y-2">
            <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
              <span className="text-fg">
                {formatBytes(usageBytes)} used
                {status.unlimited ? <span className="text-fg-dim"> · Unlimited</span> : configuredLimitBytes ? <span className="text-fg-dim"> of {formatBytes(configuredLimitBytes)}</span> : null}
              </span>
              <span className="text-xs text-fg-faint">Limit: {formatLimit(status)} · Ready blobs: {status.readyBlobCount} · Entries: {status.readyEntryCount}</span>
            </div>
            <div className="h-2 w-full overflow-hidden rounded-full bg-white/10" aria-label="Artwork cache usage">
              <div
                className={cn("h-2 rounded-full transition-all", status.unlimited ? "bg-accent/70" : "bg-accent")}
                style={{ width: `${Math.max(0, Math.min(1, barWidth)) * 100}%` }}
              />
            </div>
          </div>

          <div className="mt-4 flex flex-wrap items-end gap-3">
            <label className={cn("flex flex-col gap-1 text-xs text-fg-faint", unlimited && "opacity-60")}>
              Cache limit (GB)
              <input
                type="number"
                min="0.1"
                step="0.1"
                inputMode="decimal"
                value={limitGb}
                onChange={(e) => setLimitGb(e.target.value)}
                disabled={busy !== null || unlimited}
                className="h-9 w-32 rounded-md bg-surface px-3 text-sm text-fg focus:outline-none focus:ring-1 focus:ring-accent disabled:cursor-not-allowed disabled:opacity-50"
              />
            </label>
            <label className="flex h-9 items-center gap-2 text-sm text-fg-dim">
              <input
                type="checkbox"
                checked={unlimited}
                disabled={busy !== null}
                onChange={(e) => setUnlimited(e.target.checked)}
              />
              Unlimited
            </label>
            <Button variant="primary" disabled={busy !== null} onClick={() => void applyLimit()}>
              {busy === "saveLimit" || busy === "setUnlimited" ? <Loader2 className="h-4 w-4 animate-spin" /> : <Save className="h-4 w-4" />}
              Apply limit
            </Button>
          </div>

          <div className="mt-3 flex flex-wrap items-center gap-2">
            <Button variant="ghost" disabled={busy !== null} onClick={() => void enforceLimit()}>
              {busy === "enforce" ? <Loader2 className="h-4 w-4 animate-spin" /> : <Database className="h-4 w-4" />}
              Enforce limit
            </Button>
          </div>
        </>
      )}

      {busy && <p className="mt-3 flex items-center gap-2 text-sm text-fg-dim"><Loader2 className="h-4 w-4 animate-spin" /> Working…</p>}
      {error && <p className="mt-3 text-sm text-danger" role="status">Artwork cache status error: {error}</p>}
      {notice && <p className={cn("mt-3 text-sm", notice.ok ? "text-fg-dim" : "text-danger")} role="status">{notice.text}</p>}
    </div>
  );
}
