import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { ChevronDown, ListMusic, SquareMenu } from "lucide-react";
import { ControlButton } from "@/components/player/TransportControls";
import { dismissSurface, Modal } from "@/components/ui/Modal";
import { usePlayerStore } from "@/store/playerStore";
import { perfLogEvent } from "@/services/perfApi";
import { QueuePanel } from "./QueuePanel";

export function QueueDrawer({ docked, onClose, onNavigate }: { docked?: boolean; onClose: () => void; onNavigate?: () => void }) {
  const [tab, setTab] = useState<"queue" | "lyrics">("queue");
  const count = usePlayerStore((s) => Math.max(0, s.queue.length - Math.max(0, s.index)));
  const id = useId();
  const dockedRef = useRef<HTMLElement>(null);

  useEffect(() => {
    perfLogEvent(crypto.randomUUID(), null, "queue.panel_visibility", "open");
    return () => perfLogEvent(crypto.randomUUID(), null, "queue.panel_visibility", "close");
  }, []);

  function switchTab(event: KeyboardEvent<HTMLDivElement>) {
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    const next = event.key === "Home" ? "queue" : event.key === "End" ? "lyrics" : tab === "queue" ? "lyrics" : "queue";
    setTab(next);
    document.getElementById(`${id}-${next}`)?.focus();
  }

  function content(dismiss: () => void, navigate: () => void) {
    return (
      <div className="queue-drawer-inner">
        <header className="queue-drawer-header">
          <div className="queue-tabs" role="tablist" aria-label="Queue and lyrics" onKeyDown={switchTab}>
            <button type="button" role="tab" id={`${id}-queue`} aria-controls={`${id}-panel`}
              aria-selected={tab === "queue"} tabIndex={tab === "queue" ? 0 : -1} onClick={() => setTab("queue")}>
              <ListMusic size={21} aria-hidden="true" /> Queue ({count})
            </button>
            <button type="button" role="tab" id={`${id}-lyrics`} aria-controls={`${id}-panel`}
              aria-selected={tab === "lyrics"} tabIndex={tab === "lyrics" ? 0 : -1} onClick={() => setTab("lyrics")}>
              <SquareMenu size={19} aria-hidden="true" /> Lyrics
            </button>
          </div>
          <ControlButton label="Close queue" onClick={dismiss}><ChevronDown size={18} aria-hidden="true" /></ControlButton>
        </header>
        <div className="queue-tab-content" id={`${id}-panel`} role="tabpanel" aria-labelledby={`${id}-${tab}`} tabIndex={0}>
          {tab === "queue" ? <QueuePanel onNavigate={navigate} showTransport={!docked} /> : <p className="queue-lyrics-empty">No lyrics available</p>}
        </div>
      </div>
    );
  }

  if (docked) {
    return (
      <aside className="queue-docked" aria-label="Queue panel" ref={dockedRef}>
        {content(() => dismissSurface(dockedRef.current, onClose), () => onNavigate?.())}
      </aside>
    );
  }

  return (
    <Modal label="Queue" className="queue-drawer" onClose={onClose} jumpThrough>
      {(dismiss, closeNow) => content(dismiss, () => { closeNow(); onNavigate?.(); })}
    </Modal>
  );
}
