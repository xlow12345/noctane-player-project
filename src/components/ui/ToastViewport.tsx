import { AlertCircle, Check, Info } from "lucide-react";
import { useToastStore } from "@/services/toast";

const icons = { success: Check, error: AlertCircle, info: Info };

export function ToastViewport({ modal = false }: { modal?: boolean }) {
  const toasts = useToastStore((state) => state.toasts);
  return (
    <div className="toast-viewport" data-modal={modal || undefined} aria-live="polite" aria-relevant="additions text">
      {toasts.map(({ id, type, message }) => {
        const Icon = icons[type];
        return <div key={id} className="app-toast" data-tone={type}><Icon size={18} aria-hidden="true" /><span>{message}</span></div>;
      })}
    </div>
  );
}
