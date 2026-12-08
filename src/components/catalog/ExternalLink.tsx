import { ExternalLink as ExternalIcon } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";

/** Opens a provider's own page in the system browser (e.g. to hear full tracks). */
export function ExternalLink({ url, label }: { url: string | null; label: string }) {
  if (!url) return null;
  return (
    <button
      type="button"
      onClick={() => void openUrl(url).catch(() => {})}
      className="flex items-center gap-1.5 text-sm text-fg-dim hover:text-fg"
    >
      <ExternalIcon className="h-3.5 w-3.5" />
      {label}
    </button>
  );
}
