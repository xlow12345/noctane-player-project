import { useEffect, useRef } from "react";
import { scheduleHoverYtDlpPrefetch } from "@/store/playerStore";

export function useYtDlpPrefetch(videoId: string | null) {
  const hover = useRef<(() => void) | undefined>(undefined);
  const focus = useRef<(() => void) | undefined>(undefined);

  const cancel = () => {
    hover.current?.();
    focus.current?.();
  };
  useEffect(() => cancel, [videoId]);

  return {
    cancel,
    hover: (pointerType: string) => {
      if (videoId && pointerType !== "touch") hover.current = scheduleHoverYtDlpPrefetch(videoId);
    },
    leave: () => hover.current?.(),
    focus: (button: HTMLButtonElement) => {
      if (videoId && button.matches(":focus-visible")) {
        focus.current = scheduleHoverYtDlpPrefetch(videoId, "focus");
      }
    },
    blur: () => focus.current?.(),
  };
}
