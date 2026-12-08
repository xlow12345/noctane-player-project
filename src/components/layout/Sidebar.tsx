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
import { GlassPanel } from "@/components/ui/GlassPanel";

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
        "flex w-full items-center gap-3 rounded-xl bg-elevated px-4 py-3 text-left font-medium transition-colors hover:bg-hover",
        running ? "border border-accent/30" : "border border-transparent",
      )}
    >
      {running ? (
        <Loader2 className="h-4 w-4 animate-spin text-accent" />
      ) : (
        <FolderPlus className="h-4 w-4 text-accent" />
      )}
      <span className="min-w-0 flex-1 truncate">
        {running
          ? progress
            ? `Importing ${progress.processed}/${progress.total}`
            : "Importing…"
          : "Import Music"}
      </span>
    </button>
  );
}

export function Sidebar({ compact = false }: { compact?: boolean }) {
  const active = sectionOf(useRoute());
  const playlists = useLibraryStore((s) => s.playlists);
  const displayName = useAuthStore((s) => s.user?.name);

  if (compact) {
    const compactItems = NAV_ITEMS.filter((item) => item.id === "home" || item.id === "search" || item.id === "library");
    return <aside className="home-sidebar">
      <button className="home-sidebar-logo" aria-label="Noctane home" onClick={() => navigate({ page: "home" })}>
        <img src="/logo.svg" alt="" draggable={false} />
      </button>
      <nav className="home-sidebar-nav" aria-label="Main navigation">
        {compactItems.map(({ id, label, icon: Icon, route }) => <button key={id} type="button" title={label} aria-label={label} aria-current={active === id ? "page" : undefined} onClick={() => navigate(route)} className={cn("home-sidebar-button", active === id && "is-active")}><Icon size={25} fill={id === "home" && active === id ? "currentColor" : "none"} /></button>)}
      </nav>
      <button type="button" className={cn("home-sidebar-settings", active === "settings" && "is-active")} title="Settings" aria-label="Settings" onClick={() => navigate({ page: "settings" })}><Settings size={24} fill="currentColor" /></button>
    </aside>;
  }

  return (
    <aside className="flex h-full w-56 min-h-0 shrink-0 flex-col">
      <GlassPanel strong className="flex h-full min-h-0 flex-col gap-4 p-4">
        <div className="flex items-center gap-3">
          <img src="/logo.svg" alt="" className="h-8 w-8 rounded-lg" draggable={false} />
          <div className="flex flex-col">
            <span className="text-lg font-bold tracking-wide gradient-text">Noctane</span>
            <span className="text-xs text-fg-faint">Music Library</span>
          </div>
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
                className={cn(
                  "flex items-center gap-3 rounded-xl px-4 py-2.5 text-left transition-all duration-200",
                  isActive
                    ? "bg-accent/10 border border-accent/30 text-accent shadow-[0_0_20px_rgba(123,92,255,0.15)]"
                    : "bg-transparent border border-transparent text-fg-dim hover:bg-white/5 hover:text-fg",
                )}
              >
                <Icon className={cn("h-5 w-5 shrink-0", isActive ? "text-accent" : "text-fg-dim")} />
                <span className="flex-1 min-w-0 truncate">{label}</span>
              </button>
            );
          })}
        </nav>

        <div className="flex min-h-0 flex-1 flex-col">
          <div className="flex items-center justify-between px-2 pt-3 pb-2 text-xs font-semibold uppercase tracking-wide text-fg-faint">
            <span>Playlists</span>
            <button
              type="button"
              aria-label="Open playlists"
              title="Playlist creation requires a backend command"
              onClick={() => navigate({ page: "playlists" })}
              className="rounded-full p-1 hover:bg-white/10 hover:text-fg"
            >
              <Plus className="h-4 w-4" />
            </button>
          </div>
          <div className="min-h-0 flex-1 space-y-1 overflow-y-auto">
            {playlists.length === 0 ? (
              <button
                type="button"
                onClick={() => navigate({ page: "playlists" })}
                className="w-full truncate rounded-lg px-3 py-2 text-left text-sm text-fg-faint hover:bg-white/5 hover:text-fg"
              >
                No playlists yet
              </button>
            ) : playlists.map((playlist) => (
              <button
                key={playlist.id}
                type="button"
                onClick={() => navigate({ page: "playlist", id: playlist.id })}
                className="w-full truncate rounded-lg px-3 py-2 text-left text-sm text-fg-dim hover:bg-white/5 hover:text-fg"
              >
                {playlist.name}
              </button>
            ))}
          </div>
        </div>

        <div className="flex flex-col gap-2 border-t border-line pt-3">
          <button
            type="button"
            onClick={() => navigate({ page: "inbox" })}
            aria-current={active === "inbox" ? "page" : undefined}
            className={cn("flex items-center gap-3 rounded-xl px-3 py-2 text-left text-sm transition-colors", active === "inbox" ? "bg-white/10 text-fg" : "text-fg-dim hover:bg-white/5 hover:text-fg")}
          >
            <Inbox className="h-4 w-4" />
            <span>Inbox</span>
          </button>
          <div className="flex items-center gap-1 rounded-xl border border-line bg-white/5 p-1">
            <button
              type="button"
              onClick={() => navigate({ page: "profile", id: "me" })}
              aria-current={active === "profile" ? "page" : undefined}
              className="flex min-w-0 flex-1 items-center gap-2 rounded-lg p-1 text-left hover:bg-white/10"
            >
              <CircleUserRound className="h-8 w-8 shrink-0 text-fg-dim" />
              <span className="min-w-0 truncate text-sm font-semibold text-fg">{displayName || "Profile"}</span>
            </button>
            <button
              type="button"
              aria-label="Settings"
              aria-current={active === "settings" ? "page" : undefined}
              onClick={() => navigate({ page: "settings" })}
              className="rounded-lg p-2 text-fg-faint hover:bg-white/10 hover:text-fg"
            >
              <Settings className="h-4 w-4" />
            </button>
          </div>
          <ImportButton />
        </div>
      </GlassPanel>
    </aside>
  );
}
