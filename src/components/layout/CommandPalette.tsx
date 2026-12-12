import { useEffect, useMemo, useState } from "react";
import { Command, Search } from "lucide-react";
import { Modal } from "@/components/ui/Modal";
import { navigate, useNavigationStore, type Route } from "@/store/navigationStore";
import { usePlayerStore } from "@/store/playerStore";
import { cn } from "@/utils/cn";

export const COMMAND_PALETTE_EVENT = "noctane:open-command-palette";

export function openCommandPalette() {
  window.dispatchEvent(new Event(COMMAND_PALETTE_EVENT));
}

interface CommandItem {
  label: string;
  category: string;
  action: () => void;
}

const PAGES: Array<[string, Route]> = [
  ["Home", { page: "home" }],
  ["Search", { page: "search" }],
  ["Your Library", { page: "library" }],
  ["Songs", { page: "songs" }],
  ["Artists", { page: "artists" }],
  ["Albums", { page: "albums" }],
  ["Playlists", { page: "playlists" }],
  ["Liked Songs", { page: "liked" }],
  ["My Profile", { page: "profile", id: "me" }],
  ["Inbox", { page: "inbox" }],
  ["Settings", { page: "settings" }],
];

export function CommandPalette({ onOpenNowPlaying, onNavigate }: { onOpenNowPlaying: () => void; onNavigate?: () => void }) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(0);
  const hasTracks = usePlayerStore((state) => state.queue.length > 0);

  useEffect(() => {
    const handleOpen = () => {
      setQuery("");
      setSelected(0);
      if (!document.querySelector("dialog.app-modal[open]:not(.command-palette)")) setOpen(true);
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        handleOpen();
      }
    };

    window.addEventListener(COMMAND_PALETTE_EVENT, handleOpen);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener(COMMAND_PALETTE_EVENT, handleOpen);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, []);

  const items = useMemo<CommandItem[]>(() => {
    const next: CommandItem[] = PAGES.map(([label, route]) => ({
      label,
      category: "Page",
      action: () => { navigate(route); onNavigate?.(); },
    }));

    const player = usePlayerStore.getState();
    if (hasTracks) {
      next.push(
        { label: "Play / Pause", category: "Action", action: player.toggle },
        { label: "Next track", category: "Action", action: player.next },
        { label: "Previous track", category: "Action", action: player.previous },
        { label: "Toggle shuffle", category: "Action", action: player.toggleShuffle },
      );
    }
    next.push({ label: "Open Now Playing", category: "Action", action: onOpenNowPlaying });

    const trimmedQuery = query.trim();
    if (trimmedQuery) {
      const searchQuery = trimmedQuery;
      next.push({
        label: `Search for “${searchQuery}”`,
        category: "Search",
        action: () => {
          useNavigationStore.getState().setQuery(searchQuery);
          useNavigationStore.getState().navigate({ page: "search" }, { keepQuery: true });
          onNavigate?.();
        },
      });
    }

    const normalizedQuery = trimmedQuery.toLocaleLowerCase();
    return next
      .filter((item) => !normalizedQuery || item.label.toLocaleLowerCase().includes(normalizedQuery))
      .slice(0, 9);
  }, [onOpenNowPlaying, onNavigate, query, hasTracks]);

  useEffect(() => {
    if (selected >= items.length) setSelected(0);
  }, [items.length, selected]);

  if (!open) return null;

  const runItem = (item: CommandItem | undefined, closeNow: () => void) => {
    if (!item) return;
    closeNow();
    item.action();
  };

  const handleKeyDown = (event: React.KeyboardEvent<HTMLInputElement>, closeNow: () => void) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setSelected((current) => (items.length ? (current + 1) % items.length : 0));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setSelected((current) => (items.length ? (current - 1 + items.length) % items.length : 0));
    } else if (event.key === "Enter") {
      event.preventDefault();
      runItem(items[selected], closeNow);
    }
  };

  return (
    <Modal label="Jump to" className="command-palette" onClose={() => setOpen(false)}>
      {(_dismiss, closeNow) => <div className="command-palette-body">
        <label className="relative block">
          <Search className="pointer-events-none absolute left-4 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-faint" />
          <input
            data-initial-focus
            role="combobox"
            aria-label="Find a page or action"
            aria-expanded="true"
            aria-controls="noctane-command-results"
            aria-activedescendant={items[selected] ? `noctane-command-${selected}` : undefined}
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setSelected(0);
            }}
            onKeyDown={(event) => handleKeyDown(event, closeNow)}
            placeholder="Find a page or action…"
            autoComplete="off"
            spellCheck={false}
            className="app-input h-12 w-full pl-11 pr-4 text-[15px]"
            style={{ userSelect: "text" }}
          />
        </label>

        <div id="noctane-command-results" role="listbox" className="mt-2 max-h-[396px] overflow-y-auto">
          {items.length ? (
            items.map((item, index) => (
              <button
                key={`${item.category}:${item.label}`}
                id={`noctane-command-${index}`}
                type="button"
                role="option"
                aria-selected={index === selected}
                onMouseEnter={() => setSelected(index)}
                tabIndex={-1}
                onClick={() => runItem(item, closeNow)}
                className={cn(
                  "flex h-11 w-full items-center gap-3 rounded-control px-3 text-left text-sm text-fg-dim transition-colors duration-(--motion-feedback)",
                  index === selected ? "bg-selected text-fg" : "hover:bg-hover hover:text-fg",
                )}
              >
                <span className="min-w-0 flex-1 truncate">{item.label}</span>
                <span className="text-[10px] uppercase tracking-[0.08em] text-fg-faint">{item.category}</span>
              </button>
            ))
          ) : (
            <div className="px-4 py-7 text-center text-sm text-fg-dim">No matches</div>
          )}
        </div>

        <div className="mt-2 flex items-center gap-2 border-t border-line px-2 pt-2 text-xs text-fg-faint">
          <Command className="h-3.5 w-3.5" aria-hidden="true" />
          <span>Navigate with ↑ ↓ and Enter</span>
          <kbd className="ml-auto rounded border border-line px-1.5 py-0.5">Esc</kbd>
          <span>to close</span>
        </div>
      </div>}
    </Modal>
  );
}
