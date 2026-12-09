import { useEffect, useMemo, useRef, useState } from "react";
import { Command, Search } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";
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

export function CommandPalette({ onOpenNowPlaying }: { onOpenNowPlaying: () => void }) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const handleOpen = () => {
      setQuery("");
      setSelected(0);
      setOpen(true);
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        handleOpen();
      } else if (event.key === "Escape") {
        setOpen(false);
      }
    };

    window.addEventListener(COMMAND_PALETTE_EVENT, handleOpen);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener(COMMAND_PALETTE_EVENT, handleOpen);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, []);

  useEffect(() => {
    if (open) inputRef.current?.focus();
  }, [open]);

  const items = useMemo<CommandItem[]>(() => {
    const next: CommandItem[] = PAGES.map(([label, route]) => ({
      label,
      category: "Page",
      action: () => navigate(route),
    }));

    const player = usePlayerStore.getState();
    if (player.queue.length > 0) {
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
        },
      });
    }

    const normalizedQuery = trimmedQuery.toLocaleLowerCase();
    return next
      .filter((item) => !normalizedQuery || item.label.toLocaleLowerCase().includes(normalizedQuery))
      .slice(0, 9);
  }, [onOpenNowPlaying, query]);

  useEffect(() => {
    if (selected >= items.length) setSelected(0);
  }, [items.length, selected]);

  if (!open) return null;

  const runSelected = () => {
    const item = items[selected];
    if (!item) return;
    setOpen(false);
    item.action();
  };

  const handleKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setSelected((current) => (items.length ? (current + 1) % items.length : 0));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setSelected((current) => (items.length ? (current - 1 + items.length) % items.length : 0));
    } else if (event.key === "Enter") {
      event.preventDefault();
      runSelected();
    }
  };

  return (
    <div
      className="fixed inset-0 z-[60] flex items-start justify-center bg-scrim px-4 pt-[min(110px,12vh)]"
      onMouseDown={(event) => event.target === event.currentTarget && setOpen(false)}
    >
      <div role="dialog" aria-modal="true" aria-label="Jump to" className="w-full max-w-[580px]">
        <GlassPanel strong
          className="rounded-dialog bg-elevated p-3 shadow-dialog"
        >
        <label className="relative block">
          <Search className="pointer-events-none absolute left-4 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-faint" />
          <input
            ref={inputRef}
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
            onKeyDown={handleKeyDown}
            placeholder="Find a page or action…"
            autoComplete="off"
            spellCheck={false}
            className="h-12 w-full rounded-control border border-control bg-app pl-11 pr-4 text-[15px] text-fg"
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
                onClick={() => {
                  setOpen(false);
                  item.action();
                }}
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
        </GlassPanel>
      </div>
    </div>
  );
}
