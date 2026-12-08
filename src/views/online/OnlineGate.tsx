import { useEffect, type ReactNode } from "react";
import { CatalogNotice } from "@/components/catalog/CatalogNotice";
import { ShelfSkeleton } from "@/components/catalog/Shelf";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { PageScroll } from "@/components/ui/Layout";
import { useCatalogStore } from "@/store/catalogStore";
import { artworkLogWrite } from "@/services/perfApi";
import type { HomeFeed } from "@/types/catalog";

/**
 * Renders a page from the online catalog loaded at launch, with proper loading,
 * error and offline states. Children only render once real data exists.
 */
export function OnlineGate({ children, className }: { children: (home: HomeFeed) => ReactNode; className?: string }) {
  const home = useCatalogStore((s) => s.home);
  const status = useCatalogStore((s) => s.status);
  const error = useCatalogStore((s) => s.error);
  const stale = useCatalogStore((s) => s.stale);
  const fetchedAt = useCatalogStore((s) => s.fetchedAt);
  const loadHome = useCatalogStore((s) => s.loadHome);
  useEffect(() => {
    if (!home && status === "idle") {
      artworkLogWrite(`home.load`, "triggered by idle state");
      void loadHome();
    } else if (home && status === "ready") {
      artworkLogWrite(`home.cached`, `sections=${home.sections.length} items=${home.sections.reduce((sum, s) => sum + s.items.length, 0)}`);
    }
  }, [home, status, loadHome]);

  if (!home) {
    if (status === "error") {
      return (
        <ErrorNotice
          title="Can't load the music catalog"
          message={`${error ?? "The music providers could not be reached."} Check your internet connection and try again.`}
          onRetry={() => void loadHome(true)}
        />
      );
    }
    return (
      <PageScroll className={className}>
        <ShelfSkeleton title="Trending now" />
        <ShelfSkeleton title="Popular artists" />
        <ShelfSkeleton title="Popular albums" />
      </PageScroll>
    );
  }

  return (
    <PageScroll className={className}>
      <CatalogNotice stale={stale} fetchedAt={fetchedAt} providers={home.providers} onRetry={() => void loadHome(true)} />
      {children(home)}
    </PageScroll>
  );
}
