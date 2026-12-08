import { Heart } from "lucide-react";
import { cn } from "@/utils/cn";

/**
 * Read-only like indicator driven by the database state.
 *
 * INTEGRATION POINT: the backend has no like/unlike command yet. When one is
 * added to `libraryApi`, turn this into a button that calls it and refreshes
 * the library store. Until then the indicator is intentionally not clickable.
 */
export function LikeIndicator({ liked }: { liked: boolean }) {
  return (
    <Heart
      aria-label={liked ? "Liked" : undefined}
      className={cn("h-4 w-4", liked ? "fill-accent text-accent" : "text-transparent")}
      strokeWidth={1.75}
    />
  );
}
