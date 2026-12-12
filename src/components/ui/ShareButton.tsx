import { useState } from "react";
import { Share2 } from "lucide-react";
import { ShareModal } from "@/components/ui/ShareModal";
import { cn } from "@/utils/cn";

interface ShareButtonProps {
  kind: "track" | "album" | "artist" | "playlist" | "profile";
  id: string;
  title: string;
  sub?: string;
  artworkUrl?: string | null;
  className?: string;
}

export function ShareButton({ kind, id, title, sub, artworkUrl, className }: ShareButtonProps) {
  const [open, setOpen] = useState(false);

  return (
    <div className="relative">
      <button
        type="button"
        aria-haspopup="dialog"
        onClick={() => setOpen(true)}
        className={cn(
          "flex h-8 w-8 items-center justify-center rounded-full bg-white/10 text-fg-dim hover:bg-white/15 hover:text-fg transition-colors",
          className,
        )}
        aria-label="Share"
      >
        <Share2 className="h-4 w-4" />
      </button>
      {open && (
        <ShareModal
          open={open}
          onClose={() => setOpen(false)}
          kind={kind}
          id={id}
          title={title}
          sub={sub}
          artworkUrl={artworkUrl}
        />
      )}
    </div>
  );
}
