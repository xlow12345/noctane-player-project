import { Music, Star, ThumbsUp, ThumbsDown } from "lucide-react";
import { GlassPanel } from "@/components/ui/GlassPanel";
import { cn } from "@/utils/cn";
import { useState } from "react";

interface RatingCardProps {
  title: string;
  artist?: string;
  artwork?: string | null;
  rating?: number | null;
  onRate?: (rating: number) => void;
  className?: string;
}

/** Rating card for tracks and albums with star rating UI. */
export function RatingCard({ title, artist, artwork, rating, onRate, className }: RatingCardProps) {
  const [hoverRating, setHoverRating] = useState<number | null>(null);
  const displayRating = rating ?? hoverRating ?? 0;

  const stars = [1, 2, 3, 4, 5];

  return (
    <GlassPanel className={cn("p-4 flex flex-col gap-3", className)}>
      <div className="flex items-start gap-3">
        {artwork && (
          <div className="flex-shrink-0">
            <img src={artwork} alt="" className="h-20 w-20 rounded-lg" draggable={false} />
          </div>
        )}
        <div className="flex-1 min-w-0">
          <h3 className="font-bold text-fg truncate">{title}</h3>
          {artist && <p className="text-sm text-fg-dim truncate">{artist}</p>}
        </div>
      </div>

      <div className="flex items-center gap-1">
        <Music className="h-4 w-4 text-fg-faint" />
        <div className="flex items-center gap-1">
          {stars.map((star) => (
            <button
              key={star}
              type="button"
              onClick={() => onRate?.(star)}
              onMouseEnter={() => setHoverRating(star)}
              onMouseLeave={() => setHoverRating(null)}
              className={cn(
                "flex h-8 w-8 items-center justify-center rounded-full transition-all duration-200",
                star <= displayRating
                  ? "bg-accent text-accent-strong shadow-[0_0_15px_rgba(123,92,255,0.3)] hover:bg-accent-strong"
                  : "bg-white/5 text-fg-dim hover:bg-white/10 hover:text-fg",
              )}
              aria-label={`Rate ${star} star${star > 1 ? "s" : ""}`}
            >
              <Star className={cn("h-4 w-4 fill-current", star <= displayRating ? "text-accent" : "text-fg-dim")} />
            </button>
          ))}
        </div>
        {rating != null && (
          <span className="ml-2 text-xs text-fg-dim">{rating}</span>
        )}
      </div>

      <div className="flex items-center gap-4 pt-2 border-t border-white/5">
        <button
          type="button"
          onClick={() => onRate?.(1)}
          className="flex items-center gap-2 rounded-lg px-3 py-1.5 text-xs transition-colors hover:bg-white/5 hover:text-fg"
        >
          <ThumbsDown className="h-4 w-4" /> Not for me
        </button>
        <button
          type="button"
          onClick={() => onRate?.(5)}
          className="flex items-center gap-2 rounded-lg px-3 py-1.5 text-xs transition-colors hover:bg-white/5 hover:text-fg"
        >
          <ThumbsUp className="h-4 w-4" /> Love it
        </button>
      </div>
    </GlassPanel>
  );
}
