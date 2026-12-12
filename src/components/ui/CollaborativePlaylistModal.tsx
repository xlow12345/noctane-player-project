import { Users, X } from "lucide-react";
import { Button } from "./Button";
import { Modal } from "./Modal";

export function CollaborativePlaylistModal({ open, onClose, playlistName }: { open: boolean; onClose: () => void; playlistName: string }) {
  if (!open) return null;
  return (
    <Modal label="Shared playlists unavailable" className="collaboration-modal" onClose={onClose} jumpThrough>
      {(dismiss) => <div className="share-dialog-body">
        <header className="app-dialog-heading">
          <h2>Shared playlists unavailable</h2>
          <button type="button" data-initial-focus aria-label="Close" className="app-icon-button" onClick={dismiss}><X size={19} aria-hidden="true" /></button>
        </header>
        <p className="flex items-start gap-3 text-fg-dim">
          <Users size={20} className="shrink-0 text-accent" aria-hidden="true" />
          “{playlistName}” is stored on this device. The local collaboration record cannot invite other listeners or synchronize edits.
        </p>
        <Button className="justify-self-end" onClick={dismiss}>Done</Button>
      </div>}
    </Modal>
  );
}
