import { create } from "zustand";
import { persist } from "zustand/middleware";

export type Rating = {
  entityType: "track" | "album" | "artist";
  entityId: string;
  rating: number; // 1-10
};

interface RatingState {
  ratings: Record<string, number>; // key: "${entityType}:${entityId}" -> rating
  setRating: (entityType: string, entityId: string, rating: number) => void;
  getRating: (entityType: string, entityId: string) => number | null;
  removeRating: (entityType: string, entityId: string) => void;
}

const ratingKey = (entityType: string, entityId: string) => `${entityType}:${entityId}`;

export const useRatingStore = create<RatingState>()(
  persist(
    (set, get) => ({
      ratings: {},

      setRating: (entityType, entityId, rating) => {
        const key = ratingKey(entityType, entityId);
        set((state) => ({
          ratings: { ...state.ratings, [key]: rating },
        }));
      },

      getRating: (entityType, entityId) => {
        const key = ratingKey(entityType, entityId);
        return get().ratings[key] ?? null;
      },

      removeRating: (entityType, entityId) => {
        const key = ratingKey(entityType, entityId);
        set((state) => {
          const { [key]: _, ...rest } = state.ratings;
          return { ratings: rest };
        });
      },
    }),
    {
      name: "noctane_ratings",
    }
  )
);
