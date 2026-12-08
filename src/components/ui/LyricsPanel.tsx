import { useState, useEffect, useRef } from "react";
import { cn } from "@/utils/cn";

interface LyricsLine {
  time: number;
  text: string;
}

interface LyricsPanelProps {
  trackId: string | null;
  currentTime: number;
  duration: number;
}

const LYRICS_DB: Record<string, LyricsLine[]> = {
  // Mock lyrics for demo - in production this would come from a lyrics provider
  "0-0": [
    { time: 0, text: "Midnight drive through the city lights" },
    { time: 5, text: "Neon signs reflect in puddles of rain" },
    { time: 10, text: "Radio static hums a lullaby" },
    { time: 15, text: "And I'm driving nowhere fast" },
    { time: 20, text: "But I don't mind the cold" },
    { time: 25, text: "The engine hums a steady beat" },
    { time: 30, text: "Dashboard lights paint the dashboard" },
    { time: 35, text: "In colors of fading streetlights" },
  ],
  "1-0": [
    { time: 0, text: "Echoes in blue beneath the surface" },
    { time: 5, text: "Ripples of memory fade to gray" },
    { time: 10, text: "I hear your voice in every shadow" },
    { time: 15, text: "But you're not here to say goodbye" },
    { time: 20, text: "The moon watches silent and cold" },
    { time: 25, text: "While stars fall like forgotten dreams" },
    { time: 30, text: "And I trace constellations alone" },
    { time: 35, text: "In the empty space you left behind" },
  ],
  "2-0": [
    { time: 0, text: "Focus flow, breath in breath out" },
    { time: 5, text: "Keyboard clicks like steady rain" },
    { time: 10, text: "The world outside fades to gray" },
    { time: 15, text: "Just me and the code and the coffee" },
    { time: 20, text: "Lines of light in the darkness" },
    { time: 25, text: "Building something from nothing" },
    { time: 30, text: "One keystroke at a time" },
    { time: 35, text: "The music keeps me company" },
  ],
  "3-0": [
    { time: 0, text: "Summer nights and bonfire smoke" },
    { time: 5, text: "Guitar strings and whiskey voices" },
    { time: 10, text: "We danced in the dirt under stars" },
    { time: 15, text: "And promised forever in July" },
    { time: 20, text: "But summers end and winters come" },
    { time: 25, text: "And I'm left with memories only" },
    { time: 30, text: "Of firelight on your face" },
    { time: 35, text: "And laughter in the cool night air" },
  ],
};

export function LyricsPanel({ trackId, currentTime, duration }: { trackId: string | null; currentTime: number; duration: number }) {
  const lyricsRef = useRef<HTMLDivElement>(null);
  const [activeLine, setActiveLine] = useState<number | null>(null);

  const lyrics = trackId ? LYRICS_DB[trackId] : null;

  useEffect(() => {
    if (!lyrics) return;

    const currentIndex = lyrics.findIndex((line, index) => {
      const nextLine = lyrics[index + 1];
      return line.time <= currentTime && (!nextLine || nextLine.time > currentTime);
    });

    if (currentIndex >= 0 && currentIndex !== activeLine) {
      setActiveLine(currentIndex);

      // Scroll the active line into view
      const el = lyricsRef.current;
      if (el) {
        const activeEl = el.querySelector(`[data-line="${currentIndex}"]`);
        if (activeEl) {
          activeEl.scrollIntoView({ behavior: "smooth", block: "center" });
        }
      }
    }
  }, [currentTime, lyrics]);

  if (!lyrics || lyrics.length === 0) {
    return (
      <div className="flex h-full items-center justify-center text-fg-faint text-sm italic">
        No lyrics available
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col items-center justify-center p-4 overflow-y-auto">
      {lyrics.map((line, index) => (
        <div
          key={index}
          data-line={index}
          className={cn(
            "text-center text-sm font-medium transition-all duration-300",
            activeLine === index
              ? "text-fg text-2xl font-bold shadow-[0_0_20px_rgba(123,92,255,0.4)]"
              : "text-fg-faint text-sm",
          )}
        >
          {line.text}
        </div>
      ))}
    </div>
  );
}
