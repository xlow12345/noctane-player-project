import type { ReactNode } from "react";
import { FolderPlus, Loader2 } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { PageScroll } from "@/components/ui/Layout";
import { MusicLoading } from "@/components/ui/MusicPage";
import { ErrorNotice } from "@/components/ui/ErrorNotice";
import { useImportStore } from "@/store/importStore";
import { useLibraryStore } from "@/store/libraryStore";

/** Shown instead of a page's content while the library is loading or failed to load. */
export function LibraryGate({ children, collection = false }: { children: ReactNode; collection?: boolean }) {
  const status = useLibraryStore((s) => s.status);
  const error = useLibraryStore((s) => s.error);
  const refresh = useLibraryStore((s) => s.refresh);

  if (status === "error") {
    return <ErrorNotice title="Could not load your library" message={error ?? ""} onRetry={refresh} />;
  }
  if (status !== "ready") {
    if (collection) return <PageScroll className="music-page"><MusicLoading label="Loading library…" /></PageScroll>;
    return (
      <div className="flex flex-1 items-center justify-center gap-2 text-fg-dim">
        <Loader2 className="h-4 w-4 animate-spin" />
        Loading library…
      </div>
    );
  }
  return <>{children}</>;
}

export function ImportMusicButton() {
  const openDialog = useImportStore((s) => s.openDialog);
  return (
    <Button variant="primary" onClick={openDialog}>
      <FolderPlus className="h-4 w-4" />
      Import Music
    </Button>
  );
}

/** Empty state for a library section when nothing has been imported yet. */
export function EmptyLibrary({
  icon,
  title,
  description,
}: {
  icon: LucideIcon;
  title: string;
  description: string;
}) {
  return <EmptyState icon={icon} title={title} description={description} action={<ImportMusicButton />} />;
}
