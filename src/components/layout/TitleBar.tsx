import { useEffect, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { cn } from "@/utils/cn";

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
      title={label}
      onClick={onClick}
      className={cn(
        "window-control flex items-center justify-center text-fg-dim transition-colors",
        danger ? "hover:bg-action hover:text-on-action" : "hover:bg-hover hover:text-fg",
      )}
    >
      {children}
    </button>
  );
}

/** Custom title bar: the native one is disabled in tauri.conf.json. */
export function TitleBar({ overlay = false, inline = false }: { overlay?: boolean; inline?: boolean }) {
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
  return (
    <header className={cn(inline ? "app-titlebar app-titlebar-inline" : "app-titlebar", overlay ? "z-[60]" : "z-10")}>
      <div data-tauri-drag-region className="flex-1" />
      {win && (
        <div className="flex">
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
