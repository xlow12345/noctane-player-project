import { ArrowLeft, Inbox } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { navigate, useNavigationStore } from "@/store/navigationStore";

/** Friend-to-friend inbox delivery is not backed by a service yet. */
export function InboxView() {
  const canGoBack = useNavigationStore((s) => s.index > 0);
  const back = useNavigationStore((s) => s.back);

  const handleBack = () => {
    if (canGoBack) back();
    else navigate({ page: "home" });
  };

  return (
    <div className="flex h-full flex-col bg-app text-fg">
      <header className="flex h-16 shrink-0 items-center justify-between border-b border-line bg-elevated/50 px-8">
        <button
          type="button"
          onClick={handleBack}
          aria-label="Go back"
          className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-fg transition-colors hover:bg-white/15"
        >
          <ArrowLeft className="h-5 w-5" />
        </button>
        <div className="flex items-center gap-2">
          <Inbox className="h-5 w-5 text-accent" />
          <h1 className="text-xl font-bold text-fg">Shared with you</h1>
        </div>
        <div className="h-10 w-10" aria-hidden="true" />
      </header>

      <main className="flex flex-1 items-center justify-center overflow-y-auto p-6">
        <GlassPanel className="flex w-full max-w-lg flex-col items-center p-8 text-center">
          <Inbox className="mb-4 h-12 w-12 text-fg-faint" aria-hidden="true" />
          <h2 className="text-lg font-bold text-fg">Your inbox is empty</h2>
          <p className="mt-2 max-w-sm text-sm leading-relaxed text-fg-dim">
            Friend-to-friend sharing is not connected yet. Shared tracks and playlists will appear here once inbox delivery is available.
          </p>
        </GlassPanel>
      </main>
    </div>
  );
}
