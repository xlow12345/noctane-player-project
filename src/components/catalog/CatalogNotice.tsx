import { CloudOff, RefreshCw } from "lucide-react";
import { PROVIDER_NAMES, type ProviderStatus } from "@/types/catalog";

interface Props {
  /** Saved data is being shown because the providers could not be reached. */
  stale?: boolean;
  fetchedAt?: number | null;
  providers?: ProviderStatus[];
  onRetry?: () => void;
}

/** Explains offline/degraded states instead of silently showing less. */
export function CatalogNotice({ stale, fetchedAt, providers, onRetry }: Props) {
  const down = (providers ?? []).filter((p) => !p.ok);
  if (!stale && down.length === 0) return null;

  const message = stale
    ? `Can't reach the music providers. Showing what was saved${fetchedAt ? ` on ${new Date(fetchedAt * 1000).toLocaleString()}` : ""}.`
    : `${down.map((p) => PROVIDER_NAMES[p.provider]).join(" and ")} ${down.length > 1 ? "are" : "is"} unavailable right now. Showing results from the other source.`;

  return (
    <div
      role="status"
      className="mb-6 flex items-center gap-3 rounded-lg bg-elevated px-4 py-3 text-sm text-fg-dim"
      title={down.map((p) => p.error).filter(Boolean).join("\n") || undefined}
    >
      <CloudOff className="h-4 w-4 shrink-0 text-fg-faint" />
      <span className="flex-1">{message}</span>
      {onRetry && (
        <button type="button" onClick={onRetry} className="flex items-center gap-1.5 text-fg hover:text-accent">
          <RefreshCw className="h-3.5 w-3.5" /> Retry
        </button>
      )}
    </div>
  );
}
