import { useEffect, useRef, useState } from "react";
import { cn } from "@/utils/cn";
import { useSettingsStore } from "@/store/settingsStore";

/** WebGL fluid background with soft moving color blobs matching the HTML reference.
 *
 * Feature-flagged: passes `disabled` to fall back to a plain background.
 * Falls back gracefully if WebGL or canvas is unavailable.
 */
export function CanvasBg({ disabled = false, className, brightnessScale = 1 }: { disabled?: boolean; className?: string; brightnessScale?: number }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [supported, setSupported] = useState(true);
  const mode = useSettingsStore((s) => s.backgroundMode);
  const colors = useSettingsStore((s) => s.backgroundColors);
  const speed = useSettingsStore((s) => s.backgroundSpeed);
  const brightness = useSettingsStore((s) => s.backgroundBrightness);
  const ambientGlow = useSettingsStore((s) => s.ambientGlow);
  const reduceMotion = useSettingsStore((s) => s.reduceMotion);
  const saturation = useSettingsStore((s) => s.saturation);
  const hueShift = useSettingsStore((s) => s.hueShift);
  const glassBlur = useSettingsStore((s) => s.glassBlur);
  const glassOpacity = useSettingsStore((s) => s.glassOpacity);
  const accent = useSettingsStore((s) => s.accent);
  const density = useSettingsStore((s) => s.density);
  const vignette = useSettingsStore((s) => s.vignette);
  const filmGrain = useSettingsStore((s) => s.filmGrain);

  useEffect(() => {
    const root = document.documentElement;
    root.dataset.density = density;
    root.style.setProperty("--color-accent", accent);
    root.style.setProperty("--glass-blur", `${glassBlur}px`);
    root.style.setProperty("--glass-opacity", String(glassOpacity / 100));
    root.style.setProperty("--ambient-glow", ambientGlow ? "1" : "0");
    root.style.setProperty("--background-vignette", String(vignette / 100));
    root.style.setProperty("--background-grain", String(filmGrain / 100));
  }, [density, accent, glassBlur, glassOpacity, ambientGlow, vignette, filmGrain]);

  useEffect(() => {
    if (disabled || mode === "plain") {
      setSupported(false);
      return;
    }
    setSupported(true);

    const canvas = canvasRef.current;
    if (!canvas) {
      setSupported(false);
      return;
    }

    const gl = canvas.getContext("webgl", { alpha: true, antialias: false });
    if (!gl) {
      // Fall back to canvas 2D if WebGL is unavailable
      tryDraw2D(canvas);
      return;
    }

    // Capture gl and canvas in consts for closures
    const glCtx: WebGLRenderingContext = gl;
    const canvasEl: HTMLCanvasElement = canvas;

    // Vertex shader: simple full-screen quad
    const vsSource = `#version 100
      attribute vec2 position;
      void main() {
        gl_Position = vec4(position, 0.0, 1.0);
      }`;

    // Fragment shader: softly blended color fields that stay behind the glass UI.
    const fsSource = `#version 100
      precision mediump float;
      uniform vec2 u_resolution;
      uniform vec3 u_color1;
      uniform vec3 u_color2;
      uniform vec3 u_color3;
      uniform float u_time;
      uniform float u_brightness;

      void main() {
        vec2 uv = gl_FragCoord.xy / u_resolution.xy;

        float t = u_time * 0.1;
        vec2 c1 = vec2(-0.08 + 0.05 * sin(t), 1.05 + 0.04 * cos(t * 0.8));
        vec2 c2 = vec2(1.08 + 0.05 * cos(t * 0.8), 0.44 + 0.08 * sin(t));
        vec2 c3 = vec2(0.48 + 0.08 * cos(t * 0.7), -0.16 + 0.04 * sin(t * 0.6));

        float b1 = exp(-dot(uv - c1, uv - c1) / 0.20);
        float b2 = exp(-dot(uv - c2, uv - c2) / 0.24);
        float b3 = exp(-dot(uv - c3, uv - c3) / 0.22);

        vec3 color = vec3(0.04, 0.05, 0.10);
        color += u_color1 * b1 * 0.58 * u_brightness;
        color += u_color2 * b2 * 0.48 * u_brightness;
        color += u_color3 * b3 * 0.52 * u_brightness;

        gl_FragColor = vec4(color, 1.0);
      }`;

    function compileShader(type: number, source: string): WebGLShader {
      const shader = glCtx.createShader(type);
      if (!shader) throw new Error("Failed to create shader");
      glCtx.shaderSource(shader, source);
      glCtx.compileShader(shader);
      if (!glCtx.getShaderParameter(shader, glCtx.COMPILE_STATUS)) {
        const info = glCtx.getShaderInfoLog(shader);
        glCtx.deleteShader(shader);
        throw new Error(`Shader compile failed: ${info}`);
      }
      return shader;
    }

    const program = glCtx.createProgram();
    if (!program) throw new Error("Failed to create program");

    glCtx.attachShader(program, compileShader(glCtx.VERTEX_SHADER, vsSource));
    glCtx.attachShader(program, compileShader(glCtx.FRAGMENT_SHADER, fsSource));
    glCtx.linkProgram(program);
    if (!glCtx.getProgramParameter(program, glCtx.LINK_STATUS)) {
      throw new Error("Program link failed");
    }
    glCtx.useProgram(program);

    const positionLoc = glCtx.getAttribLocation(program, "position");
    const posBuffer = glCtx.createBuffer();
    glCtx.bindBuffer(glCtx.ARRAY_BUFFER, posBuffer);
    glCtx.bufferData(
      glCtx.ARRAY_BUFFER,
      new Float32Array([-1, -1, 1, -1, -1, 1, -1, 1, 1, -1, 1, 1]),
      glCtx.STATIC_DRAW,
    );
    glCtx.enableVertexAttribArray(positionLoc);
    glCtx.vertexAttribPointer(positionLoc, 2, glCtx.FLOAT, false, 0, 0);

    const resLoc = glCtx.getUniformLocation(program, "u_resolution");
    const c1Loc = glCtx.getUniformLocation(program, "u_color1");
    const c2Loc = glCtx.getUniformLocation(program, "u_color2");
    const c3Loc = glCtx.getUniformLocation(program, "u_color3");
    const timeLoc = glCtx.getUniformLocation(program, "u_time");
    const brightnessLoc = glCtx.getUniformLocation(program, "u_brightness");

    const rgb = (hex: string): [number, number, number] => {
      const value = hex.replace("#", "");
      const parsed = Number.parseInt(value.length === 3 ? value.split("").map((x) => x + x).join("") : value, 16);
      return [(parsed >> 16 & 255) / 255, (parsed >> 8 & 255) / 255, (parsed & 255) / 255];
    };
    const [color1, color2, color3] = colors.map(rgb);

    // Resize canvas to match display size
    function resize() {
      const dpr = window.devicePixelRatio || 1;
      const rect = canvasEl.getBoundingClientRect();
      canvasEl.width = rect.width * dpr;
      canvasEl.height = rect.height * dpr;
      glCtx.viewport(0, 0, canvasEl.width, canvasEl.height);
    }
    window.addEventListener("resize", resize);
    resize();

    let startTime = performance.now();
    let rafId: number;

    function render(now: number) {
      const t = (now - startTime) / 1000;
      glCtx.uniform2f(resLoc!, canvasEl.width, canvasEl.height);
      const motion = reduceMotion ? 0 : speed / 50;
      glCtx.uniform3f(c1Loc!, ...color1);
      glCtx.uniform3f(c2Loc!, ...color2);
      glCtx.uniform3f(c3Loc!, ...color3);
      glCtx.uniform1f(timeLoc!, reduceMotion || mode === "glow" ? 0 : t * speed / 50);
      glCtx.uniform1f(brightnessLoc!, brightness / 50);
      glCtx.drawArrays(glCtx.TRIANGLES, 0, 6);
      rafId = requestAnimationFrame(render);
    }
    rafId = requestAnimationFrame(render);

    return () => {
      window.removeEventListener("resize", resize);
      cancelAnimationFrame(rafId);
      glCtx.deleteProgram(program);
      glCtx.deleteBuffer(posBuffer);
    };
  }, [disabled, mode, colors, speed, brightness, reduceMotion]);

  if (!supported) {
    return null;
  }

  return (
    <>
    <canvas
      ref={canvasRef}
      style={{
        opacity: ambientGlow ? 1 : 0,
        filter: `saturate(${saturation * 2}%) hue-rotate(${(hueShift - 50) * 3.6}deg) brightness(${brightness * 1.4 * brightnessScale}%)`,
        transition: "opacity 180ms ease",
      }}
      className={cn(
        "fixed inset-0 z-0 w-full h-full block pointer-events-none",
        className,
      )}
    />
    {vignette > 0 && <div aria-hidden="true" className="pointer-events-none fixed inset-0 z-0" style={{ background: `radial-gradient(ellipse at center, transparent 42%, rgba(0,0,0,${vignette / 100}) 100%)` }} />}
    {filmGrain > 0 && <div aria-hidden="true" className="pointer-events-none fixed inset-0 z-0" style={{ backgroundImage: "url(\"data:image/svg+xml,%3Csvg viewBox='0 0 180 180' xmlns='http://www.w3.org/2000/svg'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='.85' numOctaves='3' stitchTiles='stitch'/%3E%3C/filter%3E%3Crect width='100%25' height='100%25' filter='url(%23n)' opacity='.4'/%3E%3C/svg%3E\")", opacity: filmGrain / 100 }} />}
    </>
  );
}

function tryDraw2D(canvas: HTMLCanvasElement) {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;

  const ctx2d: CanvasRenderingContext2D = ctx;
  const canvasEl2d: HTMLCanvasElement = canvas;
  const dpr = window.devicePixelRatio || 1;
  const resize = () => {
    const rect = canvasEl2d.getBoundingClientRect();
    canvasEl2d.width = rect.width * dpr;
    canvasEl2d.height = rect.height * dpr;
  };
  window.addEventListener("resize", resize);
  resize();

  let start = performance.now();
  let rafId: number;

  function draw(now: number) {
    const t = (now - start) / 1000;
    ctx2d.clearRect(0, 0, canvasEl2d.width, canvasEl2d.height);

    const cx = canvasEl2d.width / 2;
    const cy = canvasEl2d.height / 2;
    const radius = Math.min(cx, cy) * 0.6;

    const colors = [
      [123, 92, 255, 0.15],    // #7B5CFF
      [200, 109, 215, 0.12],   // #C86DD7
      [63, 167, 255, 0.10],    // #3FA7FF
    ];

    colors.forEach(([r, g, b, a], i) => {
      const angle = t * 0.5 + i * 2;
      const x = cx + Math.cos(angle) * radius * 0.4;
      const y = cy + Math.sin(angle) * radius * 0.4;
      const grad = ctx2d.createRadialGradient(x, y, 0, x, y, radius);
      grad.addColorStop(0, `rgba(${r},${g},${b},${a})`);
      grad.addColorStop(1, "rgba(0,0,0,0)");
      ctx2d.fillStyle = grad;
      ctx2d.fillRect(0, 0, canvasEl2d.width, canvasEl2d.height);
    });

    rafId = requestAnimationFrame(draw);
  }
  rafId = requestAnimationFrame(draw);

  return () => {
    window.removeEventListener("resize", resize);
    cancelAnimationFrame(rafId);
  };
}
