import { CircleUserRound, FolderPlus, Heart, Home, Inbox, ListMusic, Loader2, Plus, Search, Settings } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { useImportStore } from "@/store/importStore";
import { useLibraryStore } from "@/store/libraryStore";
import { useAuthStore } from "@/store/authStore";
import {
  navigate,
  sectionOf,
  useRoute,
  type Route,
  type SectionId,
} from "@/store/navigationStore";
import { cn } from "@/utils/cn";

const NAV_ITEMS = [
  { id: "home", label: "Home", icon: Home, route: { page: "home" } },
  { id: "search", label: "Search", icon: Search, route: { page: "search" } },
  { id: "library", label: "Your Library", icon: ListMusic, route: { page: "library" } },
  { id: "liked", label: "Liked Songs", icon: Heart, route: { page: "liked" } },
] satisfies { id: SectionId; label: string; icon: LucideIcon; route: Route }[];

function ImportButton() {
  const status = useImportStore((s) => s.status);
  const progress = useImportStore((s) => s.progress);
  const openDialog = useImportStore((s) => s.openDialog);
  const running = status === "running";

  return (
    <button
      type="button"
      onClick={openDialog}
      className={cn(
        "sidebar-import flex w-full items-center gap-2 rounded-control px-2 text-left font-medium transition-colors hover:bg-hover",
        running ? "border border-accent" : "border border-line",
      )}
    >
      {running ? (
        <Loader2 className="size-4 shrink-0 animate-spin text-accent" aria-hidden="true" />
      ) : (
        <FolderPlus className="size-[18px] shrink-0 text-accent" aria-hidden="true" />
      )}
      <span className="min-w-0 flex-1">
        {running
          ? progress
            ? `Importing ${progress.processed}/${progress.total}`
            : "Importing…"
          : "Import Music"}
      </span>
    </button>
  );
}

export function Sidebar() {
  const active = sectionOf(useRoute());
  const playlists = useLibraryStore((s) => s.playlists);
  const displayName = useAuthStore((s) => s.user?.name);

  return (
    <aside className="app-sidebar">
      <div className="sidebar-brand flex items-center gap-3">
        <img src="/logo.svg" alt="" width={32} height={32} draggable={false} />
        <span className="sidebar-wordmark">Noctane</span>
      </div>

      <nav className="flex flex-col gap-1" aria-label="Main navigation">
        {NAV_ITEMS.map(({ id, label, icon: Icon, route }) => {
          const isActive = active === id;
          return (
            <button
              key={id}
              type="button"
              onClick={() => navigate(route)}
              aria-current={isActive ? "page" : undefined}
              className="sidebar-nav-item"
            >
              <Icon size={18} aria-hidden="true" />
              <span className="flex-1 min-w-0 truncate">{label}</span>
            </button>
          );
        })}
      </nav>

      <div className="sidebar-playlists flex min-h-0 flex-1 flex-col">
        <div className="flex items-center justify-between px-2 text-metadata font-semibold text-fg-dim">
          <span>Playlists</span>
          <button
            type="button"
            aria-label="Open playlists"
            title="Open playlists"
            onClick={() => navigate({ page: "playlists" })}
            className="grid size-8 place-items-center rounded-control hover:bg-hover hover:text-fg"
          >
            <Plus className="h-4 w-4" />
          </button>
        </div>
        <div className="min-h-0 flex-1 space-y-1 overflow-y-auto">
          {playlists.length === 0 ? (
            <button
              type="button"
              onClick={() => navigate({ page: "playlists" })}
              className="w-full truncate rounded-control px-2 py-2 text-left text-sm text-fg-faint hover:bg-hover hover:text-fg"
            >
              No playlists yet
            </button>
          ) : playlists.map((playlist) => (
            <button
              key={playlist.id}
              type="button"
              onClick={() => navigate({ page: "playlist", id: playlist.id })}
              className="w-full truncate rounded-control px-2 py-2 text-left text-sm text-fg-dim hover:bg-hover hover:text-fg"
            >
              {playlist.name}
            </button>
          ))}
        </div>
      </div>

      <div className="sidebar-footer">
        <button
          type="button"
          onClick={() => navigate({ page: "inbox" })}
          aria-current={active === "inbox" ? "page" : undefined}
          className="sidebar-nav-item"
        >
          <Inbox size={18} aria-hidden="true" />
          <span>Inbox</span>
        </button>
        <div className="sidebar-account">
          <button
            type="button"
            onClick={() => navigate({ page: "profile", id: "me" })}
            aria-current={active === "profile" ? "page" : undefined}
            className="flex min-w-0 flex-1 items-center gap-2 rounded-lg p-1 text-left hover:bg-hover"
          >
            <CircleUserRound size={20} className="shrink-0 text-fg-dim" aria-hidden="true" />
            <span className="min-w-0 truncate text-sm font-semibold text-fg">{displayName || "Profile"}</span>
          </button>
          <button
            type="button"
            aria-label="Settings"
            aria-current={active === "settings" ? "page" : undefined}
            onClick={() => navigate({ page: "settings" })}
            className="grid size-9 shrink-0 place-items-center rounded-control text-fg-dim hover:bg-selected hover:text-fg"
          >
            <Settings className="h-4 w-4" />
          </button>
        </div>
        <ImportButton />
      </div>
    </aside>
  );
}
