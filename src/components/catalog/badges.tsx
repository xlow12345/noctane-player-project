import { openUrl } from "@tauri-apps/plugin-opener";
import { cn } from "@/utils/cn";
import { PROVIDER_NAMES, type PlaybackKind, type ProviderId } from "@/types/catalog";

/** SoundCloud's own logo, linking to the work on SoundCloud as its attribution rules require. */
export function SoundcloudAttribution({ href, className }: { href?: string | null; className?: string }) {
  const logo = <img src="/soundcloud-logo-white.png" alt="SoundCloud" draggable={false} className="h-3.5 w-auto" />;
  if (!href) return <span className={className}>{logo}</span>;
  return (
    <button
      type="button"
      title="Open on SoundCloud"
      onClick={() => void openUrl(href).catch(() => {})}
      className={cn("opacity-80 transition-opacity hover:opacity-100", className)}
    >
      {logo}
    </button>
  );
}

export function ProviderBadge({
  provider,
  license,
  href,
  className,
}: {
  provider: ProviderId;
  /** Shown on hover, so attribution travels with the track. */
  license?: string | null;
  /** The work's page at the provider, linked where the provider's terms require it. */
  href?: string | null;
  className?: string;
}) {
  if (provider === "soundcloud") return <SoundcloudAttribution href={href} className={className} />;
  return (
    <span className={cn("text-xs text-fg-faint", className)} title={license ? `${PROVIDER_NAMES[provider]} · ${license}` : undefined}>
      {PROVIDER_NAMES[provider]}
    </span>
  );
}

/**
 * Everything that is playable is a full track, so only the exception is labelled:
 * entries that can't be played say so, and why.
 */
export function AvailabilityBadge({
  kind,
  reason,
  className,
}: {
  kind: PlaybackKind;
  reason?: string | null;
  className?: string;
}) {
  if (kind === "full") return null;
  // Entries from metadata-only sources say so instead of claiming a failure.
  const metadataOnly = reason?.startsWith("Metadata only") ?? false;
  return (
    <span
      title={reason ?? "This track can't be played"}
      className={cn(
        "inline-flex shrink-0 items-center rounded px-1.5 py-0.5 text-[10px] uppercase tracking-wide",
        metadataOnly ? "bg-white/10 text-fg-dim" : "bg-danger/10 text-danger",
        className,
      )}
    >
      {metadataOnly ? "Metadata only" : "Unavailable"}
    </span>
  );
}
