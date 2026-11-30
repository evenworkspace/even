#!/usr/bin/env node
// Audit every foreground/background pair the engine actually paints, in BOTH
// modes, for every theme in the pack.
//
// build.mjs only checked five pairs, which is why themes could ship looking
// right in dark and wrong in light: accent-foreground on accent, and
// sidebar-accent-foreground on sidebar-accent, were never checked at all — and
// those are the surfaces a theme is most likely to author for one mode only.
//
// Usage: node themes/audit.mjs [--json]

import { readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const themes = JSON.parse(readFileSync(join(ROOT, "landing", "theme-pack", "even-themes.json"), "utf8"));

const hex = (c) => {
  const m = /^#?([0-9a-f]{6})$/i.exec(String(c).trim());
  if (!m) throw new Error(`bad color ${c}`);
  return [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16));
};
const lin = (v) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : Math.pow((v / 255 + 0.055) / 1.055, 2.4));
const lum = (c) => { const [r, g, b] = hex(c).map(lin); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };

// text: real body copy, must clear WCAG AA 4.5.
// ui:   text on a fill, or secondary text — AA large / non-text 3.0.
// edge: a boundary only needs to be perceivable. Real systems sit low here —
//       Tailwind slate-200 on white is 1.23, GitHub 1.45, Ant Design 1.41 — so
//       1.2 catches a border that has genuinely vanished without flagging the
//       subtle-by-design ones.
const PAIRS = [
  ["foreground", "background", 4.5, "text"],
  ["card-foreground", "card", 4.5, "text"],
  ["popover-foreground", "popover", 4.5, "text"],
  ["secondary-foreground", "secondary", 4.5, "text"],
  ["muted-foreground", "background", 3.0, "ui"],
  ["muted-foreground", "muted", 3.0, "ui"],
  ["primary-foreground", "primary", 3.0, "ui"],
  ["accent-foreground", "accent", 3.0, "ui"],
  ["destructive-foreground", "destructive", 3.0, "ui"],
  ["success-foreground", "success", 3.0, "ui"],
  ["warning-foreground", "warning", 3.0, "ui"],
  ["info-foreground", "info", 3.0, "ui"],
  ["sidebar-foreground", "sidebar", 4.5, "text"],
  ["sidebar-primary-foreground", "sidebar-primary", 3.0, "ui"],
  ["sidebar-accent-foreground", "sidebar-accent", 3.0, "ui"],
  ["border", "background", 1.2, "edge"],
  ["sidebar-border", "sidebar", 1.2, "edge"],
  ["ring", "background", 1.2, "edge"],
];

const findings = [];
for (const t of themes) {
  for (const mode of ["light", "dark"]) {
    const s = t[mode];
    for (const [fg, bg, min, kind] of PAIRS) {
      const r = ratio(s[fg], s[bg]);
      if (r < min) findings.push({ id: t.id, name: t.name, mode, pair: `${fg}/${bg}`, ratio: +r.toFixed(2), min, kind });
    }
    // A mode that never darkens/lightens relative to the other is a sign the
    // theme was authored for one mode and copied into the other.
    if (mode === "dark" && lum(s.background) > lum(t.light.background)) {
      findings.push({ id: t.id, name: t.name, mode, pair: "background inversion", ratio: 0, min: 0, kind: "mode" });
    }
  }

  // Contrast is per-pair and cannot see a light mode that never happened: Frame
  // and Ceefax both passed every pair above while painting the dark mode's
  // pure-black rail onto a white canvas. The tell is a dark surface carried into
  // light mode BYTE-IDENTICAL to its dark-mode value — nobody chooses the same
  // hex for both modes on purpose. A dark rail that differs between modes is a
  // real design choice (Slack's aubergine, AWS's masthead, PatternFly's console)
  // and is deliberately not flagged.
  if (lum(t.light.background) > 0.5) {
    for (const k of ["sidebar", "card", "popover", "secondary", "muted", "input", "accent"]) {
      if (t.light[k].toLowerCase() === t.dark[k].toLowerCase() && lum(t.light[k]) < 0.25) {
        findings.push({ id: t.id, name: t.name, mode: "light", pair: `${k} copied from dark`, ratio: 0, min: 0, kind: "mode" });
      }
    }
  }
}

if (process.argv.includes("--json")) {
  console.log(JSON.stringify(findings, null, 2));
} else {
  const byTheme = new Map();
  for (const f of findings) {
    if (!byTheme.has(f.id)) byTheme.set(f.id, []);
    byTheme.get(f.id).push(f);
  }
  console.log(`${themes.length} themes, ${PAIRS.length} pairs x 2 modes = ${themes.length * PAIRS.length * 2} checks`);
  console.log(`${findings.length} failing pair(s) across ${byTheme.size} theme(s)\n`);
  const modeCount = { light: 0, dark: 0 };
  const pairCount = new Map();
  for (const f of findings) {
    modeCount[f.mode] = (modeCount[f.mode] ?? 0) + 1;
    pairCount.set(f.pair, (pairCount.get(f.pair) ?? 0) + 1);
  }
  console.log("by mode:  ", JSON.stringify(modeCount));
  console.log("by pair:  ");
  for (const [p, n] of [...pairCount.entries()].sort((a, b) => b[1] - a[1])) console.log(`   ${String(n).padStart(3)}  ${p}`);
  console.log("\nworst offenders:");
  for (const [id, fs] of [...byTheme.entries()].sort((a, b) => b[1].length - a[1].length).slice(0, 20)) {
    console.log(`   ${id.padEnd(13)} ${String(fs.length).padStart(2)}  ${fs.map((f) => `${f.mode}:${f.pair}=${f.ratio}`).slice(0, 3).join("  ")}`);
  }
}
process.exit(findings.length ? 1 : 0);
