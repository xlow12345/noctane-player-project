import { ChevronLeft, ChevronRight, Search } from "lucide-react";
import { useNavigationStore, useRoute, type Route } from "@/store/navigationStore";
import { useScopeStore } from "@/store/scopeStore";
import { cn } from "@/utils/cn";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { openCommandPalette } from "@/components/layout/CommandPalette";

/** Pages whose content can be switched between the online catalog and the local library. */
const SCOPED_PAGES: Route["page"][] = ["songs", "artists", "albums"];

function ScopeTabs() {
  const scope = useScopeStore((s) => s.scope);
  const setScope = useScopeStore((s) => s.setScope);
  return (
    <GlassPanel className="flex rounded-xl bg-elevated p-0.5 text-sm border-none shadow-none">
      {(["online", "local"] as const).map((value) => (
        <button
          key={value}
          type="button"
          role="tab"
          aria-selected={scope === value}
          onClick={() => setScope(value)}
          className={cn(
            "rounded-lg px-3 py-1 capitalize transition-colors",
            scope === value ? "bg-accent/20 text-accent border border-accent/40" : "text-fg-dim hover:text-fg",
          )}
        >
          {value}
        </button>
      ))}
    </GlassPanel>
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
      className={cn(
        "flex h-9 w-9 items-center justify-center rounded-xl bg-elevated text-fg-dim transition-all duration-200",
        disabled ? "cursor-default opacity-40" : "hover:bg-white/5 hover:text-fg",
      )}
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
    <div className="relative z-10 flex h-12 shrink-0 items-center gap-3 px-8 pt-2">
      <div className="flex gap-2">
        <NavArrow label="Back" disabled={!canGoBack} onClick={back}>
          <ChevronLeft className="h-4 w-4" />
        </NavArrow>
        <NavArrow label="Forward" disabled={!canGoForward} onClick={forward}>
          <ChevronRight className="h-4 w-4" />
        </NavArrow>
      </div>

      {scoped && <ScopeTabs />}
      <div className="flex-1" />
      <button
        type="button"
        onClick={openCommandPalette}
        className="flex h-9 items-center gap-2 rounded-xl border border-line bg-elevated px-3 text-sm text-fg-dim transition-colors hover:bg-white/5 hover:text-fg"
      >
        <Search className="h-4 w-4" />
        <span>Jump to…</span>
        <kbd className="ml-1 rounded border border-line px-1.5 py-0.5 text-[10px] text-fg-faint">Ctrl K</kbd>
      </button>
    </div>
  );
}
