import { useEffect, useRef, useState } from "react";
import { cn } from "@/utils/cn";

interface PointerMagnetProps {
  children: React.ReactNode;
  className?: string;
  strength?: number;
}

/** PointerMagnet wraps children and creates a cursor attraction effect.
 *  When the cursor is near the wrapped element, it gently pulls toward the cursor.
 *  Inspired by the HTML reference's pointer-magnet effect.
 */
export function PointerMagnet({
  children,
  className,
  strength = 0.15,
}: PointerMagnetProps) {
  const ref = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState({ x: 0, y: 0 });

  useEffect(() => {
    const el = ref.current;
    if (!el) return;

    let animationFrame: number;
    let mouseX = 0;
    let mouseY = 0;
    let currentX = 0;
    let currentY = 0;

    const handleMouseMove = (e: MouseEvent) => {
      mouseX = e.clientX;
      mouseY = e.clientY;
    };

    const animate = () => {
      const rect = el.getBoundingClientRect();
      const centerX = rect.left + rect.width / 2;
      const centerY = rect.top + rect.height / 2;

      const dx = mouseX - centerX;
      const dy = mouseY - centerY;
      const distance = Math.sqrt(dx * dx + dy * dy);

      // Only attract when cursor is within 150px
      if (distance < 150) {
        const force = (150 - distance) / 150;
        const moveX = (dx * force * strength) / 2;
        const moveY = (dy * force * strength) / 2;

        currentX += (moveX - currentX) * 0.15;
        currentY += (moveY - currentY) * 0.15;
      } else {
        currentX += (0 - currentX) * 0.15;
        currentY += (0 - currentY) * 0.15;
      }

      setPosition({ x: currentX, y: currentY });
      animationFrame = requestAnimationFrame(animate);
    };

    window.addEventListener("mousemove", handleMouseMove);
    animationFrame = requestAnimationFrame(animate);

    return () => {
      window.removeEventListener("mousemove", handleMouseMove);
      cancelAnimationFrame(animationFrame);
    };
  }, [strength]);

  return (
    <div
      ref={ref}
      className={cn(
        "relative inline-block transition-transform duration-100 ease-out",
        className,
      )}
      style={{ transform: `translate(${position.x}px, ${position.y}px)` }}
    >
      {children}
    </div>
  );
}
