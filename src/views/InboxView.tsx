import { ArrowLeft, Inbox } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { PageScroll } from "@/components/ui/Layout";
import { navigate, useNavigationStore } from "@/store/navigationStore";

/** Friend-to-friend inbox delivery is not backed by a service yet. */
export function InboxView() {
  const canGoBack = useNavigationStore((state) => state.index > 0);
  const back = useNavigationStore((state) => state.back);
  const handleBack = () => canGoBack ? back() : navigate({ page: "home" });

  return (
    <PageScroll className="music-page inbox-page">
      <header className="inbox-heading">
        <Button variant="ghost" onClick={handleBack} aria-label="Go back"><ArrowLeft size={18} aria-hidden="true" /></Button>
        <h1 className="app-page-heading">Shared with you</h1>
      </header>
      <EmptyState icon={Inbox} title="Your inbox is empty" description="Friend-to-friend sharing is not connected yet. Shared tracks and playlists will appear here once inbox delivery is available." />
    </PageScroll>
  );
}
