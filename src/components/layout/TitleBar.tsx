import { useEffect, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ChevronLeft, ChevronRight, Copy, Minus, Square, X } from "lucide-react";
import { cn } from "@/utils/cn";
import { useNavigationStore } from "@/store/navigationStore";

function ControlButton({
  label,
  onClick,
  danger,
  children,
}: {
  label: string;
  onClick: () => void;
  danger?: boolean;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      onClick={onClick}
      className={cn(
        "flex h-full w-11 items-center justify-center text-fg-dim transition-colors",
        danger ? "hover:bg-danger hover:text-white" : "hover:bg-white/10 hover:text-fg",
      )}
    >
      {children}
    </button>
  );
}

/** Custom title bar: the native one is disabled in tauri.conf.json. */
export function TitleBar({ home = false, overlay = false }: { home?: boolean; overlay?: boolean }) {
  const native = isTauri();
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!native) return;
    const win = getCurrentWindow();
    let unlisten: (() => void) | undefined;
    let disposed = false;
    const sync = () => win.isMaximized().then(setMaximized).catch(() => {});
    sync();
    win.onResized(sync).then((fn) => (disposed ? fn() : (unlisten = fn)));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [native]);

  const win = native ? getCurrentWindow() : null;
  const back = useNavigationStore((s) => s.back);
  const forward = useNavigationStore((s) => s.forward);
  const canBack = useNavigationStore((s) => s.index > 0);
  const canForward = useNavigationStore((s) => s.index < s.history.length - 1);

  return (
    <header className={cn("relative flex h-9 shrink-0 items-stretch bg-transparent", overlay ? "z-[60]" : "z-10", home && "home-titlebar")}>
      <div data-tauri-drag-region className="flex-1" />
      {home && <div className="home-window-nav">
        <button type="button" aria-label="Go back" disabled={!canBack} onClick={back}><ChevronLeft size={17} /></button>
        <button type="button" aria-label="Go forward" disabled={!canForward} onClick={forward}><ChevronRight size={17} /></button>
      </div>}
      {win && (
        <div className={cn("flex", home && "home-window-controls")}>
          <ControlButton label="Minimize" onClick={() => win.minimize()}>
            <Minus className="h-4 w-4" />
          </ControlButton>
          <ControlButton
            label={maximized ? "Restore" : "Maximize"}
            onClick={() => win.toggleMaximize()}
          >
            {maximized ? <Copy className="h-3.5 w-3.5" /> : <Square className="h-3.5 w-3.5" />}
          </ControlButton>
          <ControlButton label="Close" danger onClick={() => win.close()}>
            <X className="h-4 w-4" />
          </ControlButton>
        </div>
      )}
    </header>
  );
}
