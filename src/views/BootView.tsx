import { useCallback, useEffect, useRef, useState } from "react";
import { GradientText } from "@/components/ui/GradientText";
import { cn } from "@/utils/cn";
import { useLibraryStore } from "@/store/libraryStore";
import { useCatalogStore } from "@/store/catalogStore";

const BOOT_BG = "#07060D";
const LOGO_STROKE = "#F3F0FB";
const CIRCLE_FILL = "#B9A9FA";

const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

/** Computes the waving polyline points for the Noctane logo (matches the HTML reference LOGO). */
function logoPoints(width: number, height: number): number[] {
  const cx = width / 2;
  const cy = height / 2;
  const points: number[] = [];
  const segments = 48;
  for (let i = 0; i <= segments; i++) {
    const x = cx + ((i / segments) - 0.5) * width * 0.85;
    const y = cy + Math.sin((2 * Math.PI * i) / segments) * height * 0.45;
    points.push(x, y);
  }
  return points;
}

/** Approximate the length of a polyline path. */
function pathLength(points: number[]): number {
  let len = 0;
  for (let i = 2; i < points.length; i += 2) {
    const dx = points[i] - points[i - 2];
    const dy = points[i + 1] - points[i - 1];
    len += Math.sqrt(dx * dx + dy * dy);
  }
  return len;
}

interface BootViewProps {
  onComplete: () => void;
}

export function BootView({ onComplete }: BootViewProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const rafRef = useRef<number | null>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [progress, setProgress] = useState(0);
  const [statusText, setStatusText] = useState("Initializing…");
  const [initializingError, setInitializingError] = useState<string | null>(null);
  const [resolved, setResolved] = useState(false);

  const libraryStatus = useLibraryStore((s) => s.status);
  const libraryError = useLibraryStore((s) => s.error);
  const catalogStatus = useCatalogStore((s) => s.status);
  const catalogError = useCatalogStore((s) => s.error);
  const reducedMotion = useRef<boolean>(false);

  // Detect reduced motion preference
  useEffect(() => {
    const mq = window.matchMedia(REDUCED_MOTION_QUERY);
    reducedMotion.current = mq.matches;
    const handler = () => {
      reducedMotion.current = mq.matches;
    };
    mq.addEventListener("change", handler);
    return () => mq.removeEventListener("change", handler);
  }, []);

  // Draw the animated Noctane logo on canvas
  const draw = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const dpr = window.devicePixelRatio || 1;
    const rect = canvas.getBoundingClientRect();
    canvas.width = rect.width * dpr;
    canvas.height = rect.height * dpr;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, rect.width, rect.height);

    const w = rect.width;
    const h = rect.height;

    // Background
    ctx.fillStyle = BOOT_BG;
    ctx.fillRect(0, 0, w, h);

    // Gradient glow behind logo
    const grad = ctx.createLinearGradient(0, 0, w, h);
    grad.addColorStop(0, "rgba(123, 92, 255, 0.15)");
    grad.addColorStop(0.5, "rgba(200, 109, 215, 0.1)");
    grad.addColorStop(1, "rgba(63, 167, 255, 0.15)");
    ctx.fillStyle = grad;
    ctx.fillRect(0, 0, w, h);

    // Draw logo polyline
    const pts = logoPoints(w, h);
    const len = pathLength(pts);

    ctx.beginPath();
    ctx.moveTo(pts[0], pts[1]);
    for (let i = 2; i < pts.length; i += 2) {
      ctx.lineTo(pts[i], pts[i + 1]);
    }
    ctx.strokeStyle = LOGO_STROKE;
    ctx.lineWidth = 6;
    ctx.lineCap = "round";
    ctx.lineJoin = "round";

    // Progressive reveal based on initialization progress
    ctx.setLineDash([len, len]);
    ctx.lineDashOffset = len * (1 - progress);
    ctx.stroke();
    ctx.setLineDash([]); // reset

    // Draw end circles
    const circleRadius = Math.min(w, h) * 0.12;
    const leftX = pts[0];
    const leftY = pts[1];
    const rightX = pts[pts.length - 2];
    const rightY = pts[pts.length - 1];

    ctx.fillStyle = CIRCLE_FILL;
    ctx.beginPath();
    ctx.arc(leftX, leftY, circleRadius, 0, Math.PI * 2);
    ctx.fill();
    ctx.beginPath();
    ctx.arc(rightX, rightY, circleRadius, 0, Math.PI * 2);
    ctx.fill();

    // Subtle glow around circles
    ctx.save();
    ctx.shadowColor = "#B9A9FA";
    ctx.shadowBlur = circleRadius * 0.5;
    ctx.fillStyle = CIRCLE_FILL;
    ctx.beginPath();
    ctx.arc(leftX, leftY, circleRadius * 0.5, 0, Math.PI * 2);
    ctx.fill();
    ctx.beginPath();
    ctx.arc(rightX, rightY, circleRadius * 0.5, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();
  }, [progress]);

  // Animation loop
  const animate = useCallback(
    () => {
      draw();
      rafRef.current = requestAnimationFrame(animate);
    },
    [draw],
  );

  // Start the animation loop
  useEffect(() => {
    draw();
    if (!reducedMotion.current) {
      rafRef.current = requestAnimationFrame(animate);
    }
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
      if (timerRef.current) clearTimeout(timerRef.current);
    };
  }, [draw, animate]);

  // Track real initialization progress from stores
  useEffect(() => {
    const compute = () => {
      let lib = 0;
      let cat = 0;

      if (libraryStatus === "idle") lib = 0;
      else if (libraryStatus === "loading") lib = 0.5;
      else lib = 1; // ready or error

      if (catalogStatus === "idle") cat = 0;
      else if (catalogStatus === "loading") cat = 0.5;
      else cat = 1; // ready or error

      const p = (lib + cat) / 2;
      setProgress(p);

      let text = "Initializing…";
      if (libraryStatus === "loading" || catalogStatus === "loading") {
        text = "Loading your music library…";
      } else if (libraryStatus === "ready" && catalogStatus === "ready") {
        text = "Ready.";
      } else if (libraryStatus === "error" || catalogStatus === "error") {
        text = "Initialization encountered an issue.";
      }
      setStatusText(text);

      // Both stores have resolved (ready or error) — transition is allowed
      const newlyResolved =
        (libraryStatus === "ready" || libraryStatus === "error") &&
        (catalogStatus === "ready" || catalogStatus === "error");

      const err = libraryError ?? catalogError ?? null;
      setInitializingError(err);

      if (newlyResolved && !resolved) {
        setResolved(true);
        // Small minimum display time so the boot screen isn't a flash
        timerRef.current = setTimeout(() => {
          if (!timerRef.current) return;
          onComplete();
        }, 400);
      }
    };

    compute();

    // Subscribe to store changes
    const libUnsub = useLibraryStore.subscribe(compute);
    const catUnsub = useCatalogStore.subscribe(compute);

    return () => {
      libUnsub();
      catUnsub();
      if (timerRef.current) clearTimeout(timerRef.current);
    };
  }, [libraryStatus, libraryError, catalogStatus, catalogError]);

  const handleTransition = useCallback(() => {
    if (!resolved) return;
    if (timerRef.current) clearTimeout(timerRef.current);
    onComplete();
  }, [onComplete, resolved]);

  // When onComplete is called by the parent, BootView is removed from the tree

  const showError = initializingError && (libraryStatus === "error" || catalogStatus === "error");

  return (
      <div
        className={cn(
          "fixed inset-0 z-50 flex flex-col items-center justify-center text-fg transition-opacity duration-700",
        )}
        style={{ backgroundColor: "#07060D" }}
        onClick={handleTransition}
      >
      <div className="flex flex-col items-center justify-center gap-6">
        <div className="relative">
          <canvas
            ref={canvasRef}
            className="w-[min(420px,80vw)] h-[80px]"
            aria-label="Noctane logo"
          />
        </div>
        <GradientText className="text-[clamp(34px,4vw,52px)] font-bold tracking-tight">
          Noctane
        </GradientText>
        <div className="flex w-full max-w-[320px] items-center justify-between px-4">
          <span className="text-sm font-medium text-fg-dim">{statusText}</span>
          {progress > 0 && progress < 1 && (
            <div className="h-1 w-20 rounded-full bg-white/10 overflow-hidden">
              <div
                className="h-full bg-gradient-to-r from-accent via-accent-pink to-accent-blue"
                style={{ width: `${progress * 100}%` }}
              />
            </div>
          )}
        </div>
        {showError && (
          <div className="mt-3 text-xs text-danger text-center max-w-[300px]">
            {initializingError}
          </div>
        )}
        {!reducedMotion.current && (
          <p className="mt-2 text-[10px] text-fg-faint uppercase tracking-wider">
            Click anywhere to continue
          </p>
        )}
      </div>
    </div>
  );
}
