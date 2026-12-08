import { useState } from "react";
import { Star } from "lucide-react";
import { cn } from "@/utils/cn";

interface RatingStarsProps {
  trackId: string;
  entityLabel?: "track" | "album" | "artist";
  currentRating?: number | null;
  onRate?: (rating: number) => void;
  className?: string;
  size?: "sm" | "md";
}

export function RatingStars({ trackId, entityLabel = "track", currentRating, onRate, className, size = "md" }: RatingStarsProps) {
  const [hoverRating, setHoverRating] = useState<number | null>(null);
  const displayRating = currentRating ?? hoverRating ?? 0;
  const sizeClass = size === "sm" ? "h-3 w-3" : "h-4 w-4";

  const stars = [1, 2, 3, 4, 5];

  return (
    <div
      className={cn("flex items-center gap-1", className)}
      role="group"
      aria-label={`Rate this ${entityLabel} out of 5`}
    >
      {stars.map((star) => (
        <button
          key={star}
          type="button"
          onClick={() => onRate?.(star)}
          onMouseEnter={() => setHoverRating(star)}
          onMouseLeave={() => setHoverRating(null)}
          className={cn(
            "flex h-5 w-5 items-center justify-center rounded transition-colors",
            star <= displayRating
              ? "text-accent shadow-[0_0_10px_rgba(123,92,255,0.3)]"
              : "text-fg-faint hover:text-accent",
          )}
          aria-label={`Rate ${entityLabel} ${star} out of 5`}
          title={`Rate ${star} out of 5`}
        >
          <Star className={cn(sizeClass, star <= displayRating ? "fill-current" : "")} />
        </button>
      ))}
    </div>
  );
}
