import { Share2, Link, Copy, Download, MessageCircle } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { cn } from "@/utils/cn";

interface ShareCardProps {
  title: string;
  artist?: string;
  artwork?: string | null;
  url?: string | null;
  className?: string;
}

/** Share card for tracks, albums, playlists, and profiles with copy link, download, and share options. */
export function ShareCard({ title, artist, artwork, url, className }: ShareCardProps) {
  return (
    <GlassPanel className={cn("p-4 flex flex-col gap-4", className)}>
      {/* Share target preview */}
      <div className="flex items-center gap-4 rounded-xl bg-elevated p-3">
        {artwork ? (
          <img src={artwork} alt="" className="h-16 w-16 rounded-lg object-cover" draggable={false} />
        ) : (
          <div className="h-16 w-16 rounded-lg bg-white/5 flex items-center justify-center text-fg-faint">
            <MusicShareIcon className="h-8 w-8" />
          </div>
        )}
        <div className="flex-1 min-w-0">
          <h3 className="font-bold text-fg truncate">{title}</h3>
          {artist && <p className="text-sm text-fg-dim truncate">{artist}</p>}
        </div>
      </div>

      {/* Share options */}
      <div className="grid grid-cols-2 gap-2">
        <ShareButton label="Copy link" icon={<Link className="h-4 w-4" />} onClick={() => {}} />
        <ShareButton label="Download" icon={<Download className="h-4 w-4" />} onClick={() => {}} />
        <ShareButton label="Message" icon={<MessageCircle className="h-4 w-4" />} onClick={() => {}} />
        <ShareButton label="Share" icon={<Share2 className="h-4 w-4" />} primary onClick={() => {}} />
      </div>

      {url && (
        <div className="mt-4 flex items-center gap-2 rounded-lg bg-white/5 px-3 py-2">
          <input
            type="text"
            value={url}
            readOnly
            className="flex-1 bg-transparent text-xs text-fg outline-none"
          />
          <button
            type="button"
            className="rounded-lg p-1.5 text-fg-dim hover:bg-white/10 hover:text-fg transition-colors"
            aria-label="Copy link"
          >
            <Copy className="h-4 w-4" />
          </button>
        </div>
      )}
    </GlassPanel>
  );
}

function ShareButton({
  label,
  icon,
  onClick,
  primary = false,
}: {
  label: string;
  icon: React.ReactNode;
  onClick: () => void;
  primary?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        "flex items-center justify-center gap-2 rounded-xl px-4 py-2.5 text-sm font-medium transition-all duration-200",
        primary
          ? "bg-accent text-accent-strong shadow-[0_0_20px_rgba(123,92,255,0.25)] hover:bg-accent-strong"
          : "bg-elevated text-fg hover:bg-white/5 hover:text-fg border border-transparent",
      )}
    >
      {icon}
      <span>{label}</span>
    </button>
  );
}

function MusicShareIcon({ className }: { className?: string }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      width="24"
      height="24"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
    >
      <path d="M9 18V5l12-2v13" />
      <circle cx="6" cy="18" r="3" />
      <circle cx="18" cy="16" r="3" />
    </svg>
  );
}
