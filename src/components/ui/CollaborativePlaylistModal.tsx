import { ArrowLeft, Users } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";

interface CollaborativePlaylistModalProps {
  open: boolean;
  onClose: () => void;
  playlistName: string;
}

export function CollaborativePlaylistModal({ open, onClose, playlistName }: CollaborativePlaylistModalProps) {
  if (!open) return null;

  return (
    <div className="lovable-dialog fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-sm">
      <div role="dialog" aria-modal="true" aria-labelledby="collaboration-title" className="w-full max-w-lg">
      <GlassPanel strong className="relative space-y-4 p-6">
        <button type="button" onClick={onClose} aria-label="Close" className="absolute right-4 top-4 rounded-full bg-white/10 p-2 hover:bg-white/15">
          <ArrowLeft className="h-5 w-5" />
        </button>
        <Users className="h-8 w-8 text-accent" />
        <h2 id="collaboration-title" className="text-xl font-bold">Shared playlists unavailable</h2>
        <p className="text-fg-dim">
          “{playlistName}” is stored in this device’s library. The current collaboration record is local metadata only; it does not create an invite link or share changes with other accounts.
        </p>
        <p className="text-sm text-fg-faint">Real collaboration requires authenticated membership, server-side playlist permissions, and synchronized playlist writes.</p>
        <button type="button" onClick={onClose} className="rounded-full bg-accent px-4 py-2 font-semibold text-surface">Close</button>
      </GlassPanel>
      </div>
    </div>
  );
}
