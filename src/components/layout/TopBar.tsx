import { ChevronLeft, ChevronRight, Search } from "lucide-react";
import { useNavigationStore, useRoute, type Route } from "@/store/navigationStore";
import { useScopeStore } from "@/store/scopeStore";
import { Button } from "@/components/ui/Button";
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

export function TopBar() {
  const route = useRoute();
  const canGoBack = useNavigationStore((s) => s.index > 0);
  const canGoForward = useNavigationStore((s) => s.index < s.history.length - 1);
  const { back, forward } = useNavigationStore.getState();
  const scoped = SCOPED_PAGES.includes(route.page);

  return (
    <div className="app-topbar">
      <div className="flex gap-1" role="group" aria-label="Navigation history">
        <NavArrow label="Back" disabled={!canGoBack} onClick={back}>
          <ChevronLeft className="h-4 w-4" />
        </NavArrow>
        <NavArrow label="Forward" disabled={!canGoForward} onClick={forward}>
          <ChevronRight className="h-4 w-4" />
        </NavArrow>
      </div>

      {scoped && <ScopeTabs />}
      <div className="flex-1" />
      <Button
        variant="ghost"
        onClick={openCommandPalette}
        className="topbar-jump"
      >
        <Search className="size-4" aria-hidden="true" />
        <span>Jump to…</span>
        <kbd className="jump-shortcut" aria-hidden="true">Ctrl K</kbd>
      </Button>
    </div>
  );
}
