import { useLayoutEffect, useRef, type ReactNode } from "react";
import { cn } from "@/utils/cn";
import { ToastViewport } from "./ToastViewport";

/** Play the CSS exit animation while the surface still owns focus. */
export function dismissSurface(surface: HTMLElement | null, onDismiss: () => void) {
  if (!surface) { onDismiss(); return; }
  if (surface.hasAttribute("data-leaving")) return;
  surface.setAttribute("data-leaving", "");
  const animations = surface.getAnimations?.() ?? [];
  // Reduced-motion overrides keep an effectively instant animation for other CSS callers.
  const exit = animations.filter((animation) => Number(animation.effect?.getComputedTiming().endTime) > 1);
  if (exit.length === 0) { onDismiss(); return; }
  void Promise.allSettled(exit.map((animation) => animation.finished)).then(() => {
    if (surface.isConnected && surface.hasAttribute("data-leaving")) onDismiss();
  });
}

interface ModalProps {
  label: string;
  className?: string;
  onClose: () => void;
  children: (dismiss: () => void, closeNow: () => void) => ReactNode;
  jumpThrough?: boolean;
}

/** Use the native top layer and its focus trap for dialogs inside scrolling content. */
export function Modal({ label, className, onClose, children, jumpThrough }: ModalProps) {
  const ref = useRef<HTMLDialogElement>(null);

  useLayoutEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    const opener = document.activeElement;
    dialog.showModal();
    dialog.querySelector<HTMLElement>("[data-initial-focus]")?.focus({ preventScroll: true });
    return () => {
      dialog.close();
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
    };
  }, []);

  function closeNow() {
    ref.current?.removeAttribute("data-leaving");
    ref.current?.close();
    onClose();
  }
  const dismiss = () => dismissSurface(ref.current, closeNow);

  return (
    <dialog
      ref={ref}
      aria-label={label}
      className={cn("app-modal", className)}
      onCancel={(event) => { event.preventDefault(); dismiss(); }}
      onClick={(event) => {
        event.stopPropagation();
        if (event.target === event.currentTarget) dismiss();
      }}
      onDoubleClick={(event) => event.stopPropagation()}
      onPointerEnter={(event) => event.stopPropagation()}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          dismiss();
        } else if (jumpThrough && (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
          closeNow();
        }
      }}
    >
      {children(dismiss, closeNow)}
      <ToastViewport modal />
    </dialog>
  );
}
