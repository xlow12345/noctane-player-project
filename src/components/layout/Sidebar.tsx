import { useEffect, useId, useRef, useState, type ComponentPropsWithoutRef, type ReactNode } from "react";
import { CircleArrowDown, FolderPlus, Heart, Home, Inbox, LibraryBig, ListMusic, Loader2, Search, Settings, UserRound } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { Artwork } from "@/components/ui/Artwork";
import { useImportStore } from "@/store/importStore";
import { useLibraryStore } from "@/store/libraryStore";
import { useAuthStore } from "@/store/authStore";
import { navigate, sectionOf, useRoute, type Route, type SectionId } from "@/store/navigationStore";

const NAV_ITEMS = [
  { id: "home", label: "Home", icon: Home, route: { page: "home" } },
  { id: "search", label: "Search", icon: Search, route: { page: "search" } },
  { id: "library", label: "Your Library", icon: LibraryBig, route: { page: "library" } },
  { id: "playlists", label: "Playlists", icon: ListMusic, route: { page: "playlists" } },
  { id: "liked", label: "Liked Songs", icon: Heart, route: { page: "liked" } },
] satisfies { id: SectionId; label: string; icon: LucideIcon; route: Route }[];

type RailButtonProps = Omit<ComponentPropsWithoutRef<"button">, "type" | "className"> & { label: string };

function RailButton({ label, children, ...props }: RailButtonProps) {
  return (
    <button type="button" className="sidebar-button" aria-label={label} {...props}>
      {children}
      <span className="sidebar-visible-name" aria-hidden="true">{label}</span>
      <span className="sidebar-tooltip" aria-hidden="true">{label}</span>
    </button>
  );
}

function ImportButton() {
  const running = useImportStore((s) => s.status === "running");
  const progress = useImportStore((s) => s.progress);
  const openDialog = useImportStore((s) => s.openDialog);
  const label = running
    ? progress ? `Importing ${progress.processed}/${progress.total}` : "Importing…"
    : "Import Music";

  return (
    <RailButton label={label} onClick={openDialog}>
      {running ? <Loader2 size={20} className="animate-spin" aria-hidden="true" /> : <FolderPlus size={20} aria-hidden="true" />}
    </RailButton>
  );
}

function RailPopover({ label, icon, active, onNavigate, children }: {
  label: string;
  icon: ReactNode;
  active?: boolean;
  onNavigate?: () => void;
  children: (select: (route: Route) => void) => ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const container = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const id = useId();

  useEffect(() => {
    if (!open) return;
    function dismissOutside(event: PointerEvent) {
      if (!container.current?.contains(event.target as Node)) setOpen(false);
    }
    window.addEventListener("pointerdown", dismissOutside);
    panel.current?.querySelector("button")?.focus();
    return () => window.removeEventListener("pointerdown", dismissOutside);
  }, [open]);

  function close() {
    container.current?.querySelector("button")?.focus();
    setOpen(false);
  }

  return (
    <div
      className="sidebar-popover-anchor"
      ref={container}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
      }}
      onKeyDown={(event) => {
        if (open && event.key === "Escape") {
          event.stopPropagation();
          close();
        }
      }}
    >
      <RailButton label={label} aria-expanded={open} aria-controls={id} data-current={active || undefined} onClick={() => setOpen(!open)}>
        {icon}
      </RailButton>
      <div id={id} ref={panel} className="sidebar-popover" role="group" aria-label={label} hidden={!open}>
        {open && children((route) => {
          navigate(route);
          onNavigate?.();
          close();
        })}
      </div>
    </div>
  );
}

function PlaylistShortcuts({ currentId, onNavigate }: { currentId?: number; onNavigate?: () => void }) {
  const playlists = useLibraryStore((s) => s.playlists);
  if (!playlists.length) return null;

  return (
    <ul className="sidebar-playlists" aria-label="Playlist shortcuts">
      {playlists.map(({ id, name, artworkPath }) => (
        <li key={id}>
          <RailButton label={name} data-current={currentId === id || undefined} onClick={() => {
            navigate({ page: "playlist", id });
            onNavigate?.();
          }}>
            <Artwork path={artworkPath} kind="playlist" className="sidebar-playlist-cover" />
          </RailButton>
        </li>
      ))}
    </ul>
  );
}

function ProfileButton({ active, onNavigate }: { active: SectionId; onNavigate?: () => void }) {
  const displayName = useAuthStore((s) => s.user?.name?.trim());
  const initials = displayName?.split(/\s+/).slice(0, 2).map((part) => Array.from(part)[0]).join("").toUpperCase();

  return (
    <RailPopover
      label="Profile menu"
      onNavigate={onNavigate}
      active={active === "profile" || active === "settings"}
      icon={(
        <span className="sidebar-profile" aria-hidden="true">
          <span className="sidebar-avatar">{initials || <UserRound size={15} />}</span>
          <span className="sidebar-account-name">{displayName || "Local profile"}</span>
        </span>
      )}
    >
      {(select) => (
        <>
          {displayName && <p className="sidebar-profile-name">{displayName}</p>}
          <button type="button" className="sidebar-popover-item" aria-current={active === "profile" ? "page" : undefined} onClick={() => select({ page: "profile", id: "me" })}>
            <UserRound size={16} aria-hidden="true" /> Profile
          </button>
          <button type="button" className="sidebar-popover-item" aria-current={active === "settings" ? "page" : undefined} onClick={() => select({ page: "settings" })}>
            <Settings size={16} aria-hidden="true" /> Settings
          </button>
        </>
      )}
    </RailPopover>
  );
}

export function Sidebar({ onNavigate }: { onNavigate?: () => void }) {
  const route = useRoute();
  const active = route.page === "songs" || route.page === "artists" || route.page === "albums" || route.page === "artist" || route.page === "album"
    ? "library"
    : sectionOf(route);

  return (
    <aside className="app-sidebar">
      <div className="sidebar-identity" data-tauri-drag-region>
        <img className="sidebar-brand" src="/artwork/moon-mark.svg" alt="Noctane" width={42} height={42} draggable={false} />
        <span className="sidebar-wordmark" aria-hidden="true">Noctane</span>
      </div>

      <nav className="sidebar-nav" aria-label="Main navigation">
        {NAV_ITEMS.map(({ id, label, icon: Icon, route: destination }) => (
          <div className="sidebar-nav-entry" key={id} data-section={id}>
            <RailButton label={label} aria-current={active === id ? "page" : undefined} onClick={() => {
              navigate(destination);
              onNavigate?.();
            }}>
              <Icon size={21} aria-hidden="true" />
            </RailButton>
            {id === "playlists" && <PlaylistShortcuts currentId={route.page === "playlist" ? route.id : undefined} onNavigate={onNavigate} />}
          </div>
        ))}
        <RailButton label="Downloads" disabled title="Manual downloads are unavailable">
          <CircleArrowDown size={21} aria-hidden="true" />
        </RailButton>
      </nav>

      <div className="sidebar-footer">
        <div className="sidebar-footer-actions">
          <RailButton label="Inbox" aria-current={active === "inbox" ? "page" : undefined} onClick={() => {
            navigate({ page: "inbox" });
            onNavigate?.();
          }}>
            <Inbox size={19} aria-hidden="true" />
          </RailButton>
          <ImportButton />
        </div>
        <div className="sidebar-profile-row">
          <ProfileButton active={active} onNavigate={onNavigate} />
          <button type="button" className="topbar-arrow" aria-label="Open settings" title="Settings" onClick={() => {
            navigate({ page: "settings" });
            onNavigate?.();
          }}><Settings size={19} aria-hidden="true" /></button>
        </div>
      </div>
    </aside>
  );
}
