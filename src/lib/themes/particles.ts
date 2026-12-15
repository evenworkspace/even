// Built-in ambient particle fields, drawn on a 2D canvas behind content.
//
// Themes never ship code: they name one of these effects and set a few
// clamped parameters (see fx.ts). Each field is a tiny fixed-size simulation;
// counts scale with the layer's area and are capped, and the caller drives
// step/draw from one shared, FPS-capped loop. scanlines and grain are textures,
// not particles, so they have no field here (see components/ThemeFx.tsx).

import { FX_LIMITS, type ResolvedEffect } from "./fx";
import type { AmbientEffectName } from "./types";

export const TEXTURE_EFFECTS: AmbientEffectName[] = ["scanlines", "grain"];

// Particles per 100,000 px² of layer at low density.
const PER_100K: Record<Exclude<AmbientEffectName, "scanlines" | "grain">, number> = {
  snow: 3.5,
  rain: 2.5,
  stars: 3,
  embers: 1.5,
  confetti: 1.5,
  bokeh: 0.25,
};

const SPEED = { "very-slow": 0.5, slow: 1, medium: 1.6 } as const;

export function particleCount(effect: Pick<ResolvedEffect, "name" | "density">, w: number, h: number): number {
  if (TEXTURE_EFFECTS.includes(effect.name)) return 0;
  const per = PER_100K[effect.name as keyof typeof PER_100K];
  const n = Math.round(((w * h) / 100_000) * per * (effect.density === "medium" ? 1.8 : 1));
  const min = effect.name === "bokeh" ? 3 : 2;
  return Math.max(w * h > 0 ? min : 0, Math.min(FX_LIMITS.maxParticles, n));
}

interface P {
  x: number;
  y: number;
  vx: number;
  vy: number;
  r: number; // radius / length / size
  a: number; // own alpha multiplier, 0-1
  phase: number;
  spin: number;
  c: number; // colour index
}

export interface ParticleField {
  readonly count: number;
  resize(w: number, h: number): void;
  step(dt: number): void; // seconds
  draw(ctx: CanvasRenderingContext2D): void;
}

type Rand = () => number;

export function createField(effect: ResolvedEffect, w: number, h: number, rand: Rand = Math.random): ParticleField | null {
  if (TEXTURE_EFFECTS.includes(effect.name)) return null;
  const sp = SPEED[effect.speed];
  const between = (lo: number, hi: number) => lo + rand() * (hi - lo);
  let W = w;
  let H = h;
  let t = 0;
  const ps: P[] = [];

  const spawn = (p: Partial<P>, fresh: boolean): P => {
    const base: P = { x: rand() * W, y: rand() * H, vx: 0, vy: 0, r: 1, a: 1, phase: rand() * Math.PI * 2, spin: 0, c: Math.floor(rand() * effect.colors.length) };
    switch (effect.name) {
      case "snow":
        return { ...base, y: fresh ? rand() * H : -4, vy: between(12, 28) * sp, r: between(0.8, 2.2), a: between(0.5, 1), ...p };
      case "rain": {
        const vy = between(140, 220) * sp;
        return { ...base, y: fresh ? rand() * H : -20, vy, vx: vy * 0.12, r: between(8, 16), a: between(0.4, 0.9), ...p };
      }
      case "stars":
        return { ...base, r: between(0.6, 1.6), a: between(0.4, 1), spin: between(0.15, 0.35) * sp, ...p };
      case "embers":
        return { ...base, y: fresh ? rand() * H : H + 4, vy: -between(8, 20) * sp, vx: between(-4, 4) * sp, r: between(0.8, 1.8), a: between(0.5, 1), spin: between(1.5, 3), ...p };
      case "confetti":
        return { ...base, y: fresh ? rand() * H : -6, vy: between(14, 30) * sp, vx: between(-6, 6) * sp, r: between(2, 4), a: between(0.6, 1), spin: between(-2, 2) * sp, ...p };
      case "bokeh":
        return { ...base, vx: between(-6, 6) * sp, vy: between(-4, 4) * sp, r: between(24, 70), a: between(0.3, 0.6), spin: between(0.1, 0.25) * sp, ...p };
      default:
        return base;
    }
  };

  const fill = () => {
    const n = particleCount(effect, W, H);
    ps.length = 0;
    for (let i = 0; i < n; i++) ps.push(spawn({}, true));
  };
  fill();

  // Soft circle sprites for bokeh, one per colour, rendered once.
  const sprites: (HTMLCanvasElement | null)[] = [];
  const sprite = (ci: number): HTMLCanvasElement | null => {
    if (sprites[ci] !== undefined) return sprites[ci];
    if (typeof document === "undefined") return (sprites[ci] = null);
    const c = document.createElement("canvas");
    c.width = c.height = 64;
    const g = c.getContext("2d");
    if (!g) return (sprites[ci] = null);
    const grad = g.createRadialGradient(32, 32, 0, 32, 32, 32);
    grad.addColorStop(0, effect.colors[ci]);
    grad.addColorStop(0.55, effect.colors[ci]);
    grad.addColorStop(1, "transparent");
    g.globalAlpha = 1;
    g.fillStyle = grad;
    g.beginPath();
    g.arc(32, 32, 32, 0, Math.PI * 2);
    g.fill();
    return (sprites[ci] = c);
  };

  return {
    get count() {
      return ps.length;
    },
    resize(w2, h2) {
      const grew = Math.abs(w2 * h2 - W * H) > W * H * 0.2;
      W = w2;
      H = h2;
      if (grew || ps.length !== particleCount(effect, W, H)) fill();
    },
    step(dt) {
      t += dt;
      for (let i = 0; i < ps.length; i++) {
        const p = ps[i];
        switch (effect.name) {
          case "snow":
            p.y += p.vy * dt;
            p.x += (Math.sin(t * 0.6 + p.phase) * 8 + p.vx) * dt;
            if (p.y > H + 4) ps[i] = spawn({}, false);
            break;
          case "rain":
          case "confetti":
            p.y += p.vy * dt;
            p.x += p.vx * dt;
            p.phase += p.spin * dt;
            if (p.y > H + 20) ps[i] = spawn({}, false);
            break;
          case "embers":
            p.y += p.vy * dt;
            p.x += (p.vx + Math.sin(t + p.phase) * 3) * dt;
            if (p.y < -4) ps[i] = spawn({}, false);
            break;
          case "bokeh":
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            if (p.x < -p.r) p.x = W + p.r;
            if (p.x > W + p.r) p.x = -p.r;
            if (p.y < -p.r) p.y = H + p.r;
            if (p.y > H + p.r) p.y = -p.r;
            break;
          default:
            break;
        }
        if (p.x < -20) p.x = W + 10;
        else if (p.x > W + 20) p.x = -10;
      }
    },
    draw(ctx) {
      ctx.clearRect(0, 0, W, H);
      const op = effect.opacity;
      for (const p of ps) {
        const color = effect.colors[p.c];
        switch (effect.name) {
          case "snow":
          case "stars":
          case "embers": {
            const tw =
              effect.name === "stars"
                ? 0.35 + 0.65 * (0.5 + 0.5 * Math.sin(t * p.spin * Math.PI * 2 + p.phase))
                : effect.name === "embers"
                  ? 0.6 + 0.4 * Math.sin(t * p.spin + p.phase)
                  : 1;
            ctx.globalAlpha = op * p.a * tw;
            ctx.fillStyle = color;
            ctx.beginPath();
            ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2);
            ctx.fill();
            break;
          }
          case "rain":
            ctx.globalAlpha = op * p.a;
            ctx.strokeStyle = color;
            ctx.lineWidth = 1;
            ctx.beginPath();
            ctx.moveTo(p.x, p.y);
            ctx.lineTo(p.x - p.r * 0.12, p.y - p.r);
            ctx.stroke();
            break;
          case "confetti":
            ctx.globalAlpha = op * p.a;
            ctx.fillStyle = color;
            ctx.save();
            ctx.translate(p.x, p.y);
            ctx.rotate(p.phase);
            ctx.fillRect(-p.r / 2, -p.r / 4, p.r, p.r / 2);
            ctx.restore();
            break;
          case "bokeh": {
            const s = sprite(p.c);
            const pulse = 0.75 + 0.25 * Math.sin(t * p.spin * Math.PI * 2 + p.phase);
            ctx.globalAlpha = op * p.a * pulse;
            if (s) ctx.drawImage(s, p.x - p.r, p.y - p.r, p.r * 2, p.r * 2);
            break;
          }
          default:
            break;
        }
      }
      ctx.globalAlpha = 1;
    },
  };
}
