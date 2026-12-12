import { ArrowLeft, ArrowRight, Bell, Search } from "lucide-react";
import { navigate, useNavigationStore, useRoute, type Route } from "@/store/navigationStore";
import { useScopeStore } from "@/store/scopeStore";
import { TitleBar } from "./TitleBar";
import { openCommandPalette } from "@/components/layout/CommandPalette";

/** Pages whose content can be switched between the online catalog and the local library. */
const SCOPED_PAGES: Route["page"][] = ["songs", "artists", "albums"];

function ScopeTabs() {
  const scope = useScopeStore((s) => s.scope);
  const setScope = useScopeStore((s) => s.setScope);
  return (
    <div className="workspace-scope" role="group" aria-label="Music source">
      {(["online", "local"] as const).map((value) => (
        <button
          key={value}
          type="button"
          aria-pressed={scope === value}
          onClick={() => setScope(value)}
          className="workspace-scope-button"
        >
          {value}
        </button>
      ))}
    </div>
  );
}

function NavArrow({
  label,
  disabled,
  onClick,
  children,
}: {
  label: string;
  disabled: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      title={label}
      className="topbar-arrow"
    >
      {children}
    </button>
  );
}

export function TopBar({ onCloseNowPlaying }: { onCloseNowPlaying?: () => void }) {
  const route = useRoute();
  const canGoBack = useNavigationStore((s) => s.index > 0);
  const canGoForward = useNavigationStore((s) => s.index < s.history.length - 1);
  const { back, forward } = useNavigationStore.getState();
  const scoped = !onCloseNowPlaying && SCOPED_PAGES.includes(route.page);

  return (
    <div className="app-topbar">
      <div className="flex gap-1" role="group" aria-label="Navigation history">
        <NavArrow label="Back" disabled={!canGoBack && !onCloseNowPlaying} onClick={onCloseNowPlaying ?? back}>
          <ArrowLeft size={20} aria-hidden="true" />
        </NavArrow>
        <NavArrow label="Forward" disabled={!canGoForward} onClick={() => { onCloseNowPlaying?.(); forward(); }}>
          <ArrowRight size={20} aria-hidden="true" />
        </NavArrow>
      </div>

      <button type="button" className="topbar-jump" aria-label="Search music or jump to a page" onClick={openCommandPalette}>
        <Search size={21} aria-hidden="true" />
        <span>Search for songs, artists, albums or YouTube Music…</span>
      </button>
      {scoped && <ScopeTabs />}
      <div className="topbar-drag" data-tauri-drag-region />
      <button type="button" className="topbar-arrow topbar-inbox" aria-label="Notifications and inbox" title="Inbox" onClick={() => {
        onCloseNowPlaying?.();
        navigate({ page: "inbox" });
      }}>
        <Bell size={21} aria-hidden="true" />
      </button>
      <TitleBar inline />
    </div>
  );
}
