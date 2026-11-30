#!/usr/bin/env node
// Build the downloadable Even theme pack from themes/src/corpus.mjs.
//
// The corpus authors each theme COMPACTLY (the ~18 colors that actually carry a
// design system's identity, per mode). This expands those into the full 33-token
// TokenSet the engine wants, derives status foregrounds by contrast so text is
// never illegible, then validates every theme against the same rules Even's
// importer applies and checks that no two themes look alike.
//
// Emits, into landing/theme-pack/ (kept apart from the /themes page route so
// Cloudflare Pages does not have to choose between a directory and themes.html):
//   even-themes.json        the whole pack, one array — installs in one go
//   <id>.json               one file per theme, for cherry-picking
//   manifest.json           id/name/inspiration/swatches, for the gallery page
//
// Usage: node themes/build.mjs [--quiet]

import { readFileSync, writeFileSync, mkdirSync, rmSync, readdirSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { CORPUS } from "./src/corpus.mjs";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const OUT = join(ROOT, "landing", "theme-pack");
const QUIET = process.argv.includes("--quiet");

// ── color helpers ────────────────────────────────────────────────────────────

const hex = (c) => {
  const m = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(String(c).trim());
  if (!m) throw new Error(`not a hex color: ${c}`);
  const h = m[1].length === 3 ? m[1].split("").map((x) => x + x).join("") : m[1];
  return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16));
};
const toHex = (rgb) =>
  "#" + rgb.map((v) => Math.max(0, Math.min(255, Math.round(v))).toString(16).padStart(2, "0")).join("");

const srgbToLin = (v) => {
  const s = v / 255;
  return s <= 0.04045 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
};
/** WCAG relative luminance. */
const luminance = (c) => {
  const [r, g, b] = hex(c).map(srgbToLin);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
/** WCAG contrast ratio between two colors. */
const contrast = (a, b) => {
  const [l1, l2] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (l1 + 0.05) / (l2 + 0.05);
};
/** Pick whichever of `on` candidates reads best on `bg`. */
const readableOn = (bg, candidates) =>
  candidates.map((c) => [contrast(bg, c), c]).sort((x, y) => y[0] - x[0])[0][1];

/** Mix two colors, `t` = 0 -> a, 1 -> b. */
const mix = (a, b, t) => {
  const [ra, ga, ba] = hex(a);
  const [rb, gb, bb] = hex(b);
  return toHex([ra + (rb - ra) * t, ga + (gb - ga) * t, ba + (bb - ba) * t]);
};

/** OKLab, for perceptual distance. Distinctness is judged here, not in sRGB. */
function oklab(c) {
  const [r, g, b] = hex(c).map(srgbToLin);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}
const oklabDist = (a, b) => {
  const [l1, a1, b1] = oklab(a);
  const [l2, a2, b2] = oklab(b);
  return Math.hypot(l1 - l2, a1 - a2, b1 - b2);
};

// ── expansion ────────────────────────────────────────────────────────────────

// Every token the engine requires, in its order.
const TOKEN_KEYS = [
  "background", "foreground", "card", "card-foreground", "popover",
  "popover-foreground", "primary", "primary-foreground", "secondary",
  "secondary-foreground", "muted", "muted-foreground", "accent",
  "accent-foreground", "destructive", "destructive-foreground", "border",
  "input", "ring", "success", "success-foreground", "warning",
  "warning-foreground", "info", "info-foreground", "sidebar",
  "sidebar-foreground", "sidebar-primary", "sidebar-primary-foreground",
  "sidebar-accent", "sidebar-accent-foreground", "sidebar-border", "sidebar-ring",
];

/**
 * Expand one mode's compact spec into a full TokenSet.
 * Required: bg, fg, primary, border. Everything else is derived from the design
 * system's own surface colors when given, and from the base pair when not — so a
 * sparsely authored theme still gets a coherent, legible set.
 */
function expand(spec, dark) {
  const { bg, fg, primary } = spec;
  const border = spec.border ?? mix(bg, fg, dark ? 0.16 : 0.12);
  const card = spec.card ?? (dark ? mix(bg, fg, 0.05) : bg);
  const popover = spec.popover ?? card;
  const secondary = spec.secondary ?? mix(bg, fg, dark ? 0.1 : 0.06);
  const muted = spec.muted ?? mix(bg, fg, dark ? 0.07 : 0.04);
  const mutedFg = spec.mutedFg ?? mix(fg, bg, 0.42);
  const accent = spec.accent ?? mix(bg, primary, dark ? 0.22 : 0.12);
  const accentFg = spec.accentFg ?? (dark ? mix(primary, fg, 0.35) : mix(primary, fg, 0.45));
  const destructive = spec.destructive ?? (dark ? "#f1707b" : "#d13438");
  const success = spec.success ?? (dark ? "#4ec27a" : "#137a44");
  const warning = spec.warning ?? (dark ? "#e0b137" : "#b45309");
  const info = spec.info ?? primary;
  const sidebar = spec.sidebar ?? (dark ? mix(bg, "#000000", 0.25) : mix(bg, fg, 0.03));
  const sidebarFg = spec.sidebarFg ?? fg;
  const sidebarAccent = spec.sidebarAccent ?? accent;
  // Same recipe as the canvas border, but anchored to the SIDEBAR's own surface.
  // Defaulting it to the canvas border made it vanish on any theme whose sidebar
  // is a different shade — the border was mixed against the wrong background.
  const sidebarBorder = spec.sidebarBorder ?? mix(sidebar, sidebarFg, dark ? 0.16 : 0.12);

  // Foregrounds that sit ON a saturated fill are chosen by contrast, never
  // assumed: a light-yellow warning needs dark text, a deep-red one needs light.
  const on = (fill) => readableOn(fill, ["#ffffff", "#111111", fg, bg]);

  // The sidebar's accent is NOT the canvas accent. A theme with a dark sidebar
  // in light mode (Slack's plum, Zendesk's kale) has a dark sidebar-accent while
  // its canvas accent is a pale tint — reusing the canvas accent's foreground
  // there put dark text on a dark row at 1.18:1. Keep the authored colour only
  // where it genuinely reads, else pick against the surface it actually sits on.
  const sidebarAccentFg =
    contrast(sidebarAccent, accentFg) >= 4.5
      ? accentFg
      : readableOn(sidebarAccent, [sidebarFg, "#ffffff", "#111111", fg]);

  return {
    background: bg,
    foreground: fg,
    card,
    "card-foreground": spec.cardFg ?? fg,
    popover,
    "popover-foreground": spec.cardFg ?? fg,
    primary,
    "primary-foreground": spec.primaryFg ?? on(primary),
    secondary,
    "secondary-foreground": spec.secondaryFg ?? fg,
    muted,
    "muted-foreground": mutedFg,
    accent,
    "accent-foreground": accentFg,
    destructive,
    "destructive-foreground": on(destructive),
    border,
    input: spec.input ?? secondary,
    ring: spec.ring ?? primary,
    success,
    "success-foreground": on(success),
    warning,
    "warning-foreground": on(warning),
    info,
    "info-foreground": on(info),
    sidebar,
    "sidebar-foreground": sidebarFg,
    "sidebar-primary": spec.sidebarPrimary ?? primary,
    "sidebar-primary-foreground": on(spec.sidebarPrimary ?? primary),
    "sidebar-accent": sidebarAccent,
    "sidebar-accent-foreground": sidebarAccentFg,
    "sidebar-border": sidebarBorder,
    "sidebar-ring": spec.ring ?? primary,
  };
}

function buildTheme(t) {
  const theme = {
    id: t.id,
    name: t.name,
    group: "custom",
    author: t.by ? `Inspired by ${t.by}` : undefined,
    description: t.desc,
    radius: t.radius,
    fonts: t.fonts,
    icons: t.icons,
    light: expand(t.light, false),
    dark: expand(t.dark, true),
  };
  if (t.shadow) theme.shadow = t.shadow;
  if (t.borderWidth) theme.borderWidth = t.borderWidth;
  if (t.controls) theme.controls = t.controls;
  if (t.fontImport) theme.fontImport = t.fontImport;
  // Drop undefined so the JSON stays clean.
  return JSON.parse(JSON.stringify(theme));
}

// ── validation (mirrors Even's importer) ─────────────────────────────────────

// Icon sets with real coverage. `fluent` and `remix` are declared in Even's type
// but map to nothing and bundle nothing, so a theme using them would silently
// render the default icons — excluded on purpose.
const USABLE_ICON_SETS = new Set([
  "hugeicons", "lucide", "phosphor", "material-symbols", "carbon", "tabler", "ant-design",
]);

function validate(theme) {
  const errs = [];
  if (!theme.id?.trim()) errs.push("missing id");
  if (!theme.name?.trim()) errs.push("missing name");
  if (typeof theme.radius !== "string") errs.push("missing radius");
  if (!theme.fonts?.sans || !theme.fonts?.mono) errs.push("missing fonts.sans/mono");
  if (!theme.icons?.set) errs.push("missing icons.set");
  else if (!USABLE_ICON_SETS.has(theme.icons.set)) errs.push(`icon set "${theme.icons.set}" has no coverage`);
  for (const mode of ["light", "dark"]) {
    const set = theme[mode];
    if (!set) { errs.push(`missing ${mode}`); continue; }
    const missing = TOKEN_KEYS.filter((k) => typeof set[k] !== "string");
    if (missing.length) errs.push(`${mode} missing ${missing.length}: ${missing.slice(0, 3).join(", ")}`);
    const bad = TOKEN_KEYS.filter((k) => typeof set[k] === "string" && !/^#[0-9a-f]{6}$/i.test(set[k]));
    if (bad.length) errs.push(`${mode} non-hex: ${bad.slice(0, 3).join(", ")}`);
  }
  return errs;
}

/**
 * Every foreground/background pair the engine actually paints, in both modes.
 *
 * This used to check five pairs, which let real faults ship: a theme could look
 * right in dark and wrong in light because `accent-foreground/accent` and
 * `sidebar-accent-foreground/sidebar-accent` were never checked at all. Those
 * are exactly the surfaces a theme authors for one mode and inherits in the
 * other. themes/audit.mjs reports against this same list.
 *
 * text 4.5 (WCAG AA body), ui 3.0 (text on a fill / secondary text), edge 1.2 —
 * borders are subtle by design in real systems (Tailwind slate-200 on white is
 * 1.23, GitHub 1.45), so 1.2 catches one that has vanished without flagging the
 * deliberately quiet ones.
 */
const PAIRS = [
  ["foreground", "background", 4.5],
  ["card-foreground", "card", 4.5],
  ["popover-foreground", "popover", 4.5],
  ["secondary-foreground", "secondary", 4.5],
  ["muted-foreground", "background", 3.0],
  ["muted-foreground", "muted", 3.0],
  ["primary-foreground", "primary", 3.0],
  ["accent-foreground", "accent", 3.0],
  ["destructive-foreground", "destructive", 3.0],
  ["success-foreground", "success", 3.0],
  ["warning-foreground", "warning", 3.0],
  ["info-foreground", "info", 3.0],
  ["sidebar-foreground", "sidebar", 4.5],
  ["sidebar-primary-foreground", "sidebar-primary", 3.0],
  ["sidebar-accent-foreground", "sidebar-accent", 3.0],
  ["border", "background", 1.2],
  ["sidebar-border", "sidebar", 1.2],
  ["ring", "background", 1.2],
];

function contrastWarnings(theme) {
  const out = [];
  for (const mode of ["light", "dark"]) {
    const s = theme[mode];
    for (const [fg, bg, min] of PAIRS) {
      const r = contrast(s[fg], s[bg]);
      if (r < min) out.push(`${mode} ${fg}/${bg} ${r.toFixed(2)} < ${min}`);
    }
    // Dark mode that is not actually darker means one mode was copied wholesale.
    if (mode === "dark" && luminance(s.background) > luminance(theme.light.background))
      out.push("dark background is lighter than light background");
  }
  return out;
}

// ── distinctness ─────────────────────────────────────────────────────────────

/**
 * Two themes read as "the same" when their brand color AND their surfaces are
 * both close. A shared primary is fine if the surfaces differ (a blue on white
 * vs a blue on near-black are not the same theme), so this scores the pair
 * jointly and only complains when nothing separates them.
 */
function tooSimilar(a, b) {
  const primary = Math.min(oklabDist(a.light.primary, b.light.primary), oklabDist(a.dark.primary, b.dark.primary));
  const surface = oklabDist(a.light.background, b.light.background) + oklabDist(a.dark.background, b.dark.background);
  const shape = a.radius === b.radius ? 0 : 0.05;
  const icons = a.icons.set === b.icons.set ? 0 : 0.05;
  const font = a.fonts.sans === b.fonts.sans ? 0 : 0.05;
  const score = primary + surface + shape + icons + font;
  return score < 0.16 ? score : null;
}

// ── build ────────────────────────────────────────────────────────────────────

const themes = CORPUS.map(buildTheme);
let failed = 0;

const seen = new Set();
for (const t of themes) {
  if (seen.has(t.id)) { console.error(`FAIL duplicate id: ${t.id}`); failed++; }
  seen.add(t.id);
  const errs = validate(t);
  if (errs.length) { console.error(`FAIL ${t.id}: ${errs.join("; ")}`); failed++; }
  const warns = contrastWarnings(t);
  if (warns.length) { console.error(`FAIL ${t.id}: contrast ${warns.join("; ")}`); failed++; }
}

for (let i = 0; i < themes.length; i++) {
  for (let j = i + 1; j < themes.length; j++) {
    const score = tooSimilar(themes[i], themes[j]);
    if (score !== null) {
      console.error(`FAIL too similar: ${themes[i].id} vs ${themes[j].id} (score ${score.toFixed(3)})`);
      failed++;
    }
  }
}

if (failed) {
  console.error(`\n${failed} problem(s). Nothing written.`);
  process.exit(1);
}

rmSync(OUT, { recursive: true, force: true });
mkdirSync(OUT, { recursive: true });
writeFileSync(join(OUT, "even-themes.json"), JSON.stringify(themes, null, 2) + "\n");
for (const t of themes) writeFileSync(join(OUT, `${t.id}.json`), JSON.stringify(t, null, 2) + "\n");

const manifest = {
  version: 1,
  count: themes.length,
  themes: themes.map((t) => ({
    id: t.id, name: t.name, author: t.author, description: t.description,
    radius: t.radius, shadow: t.shadow ?? "default", icons: t.icons.set,
    sans: t.fonts.sans.split(",")[0].replace(/"/g, ""),
    mono: t.fonts.mono.split(",")[0].replace(/"/g, ""),
    swatch: {
      light: [t.light.background, t.light.card, t.light.primary, t.light.accent, t.light.sidebar, t.light.foreground],
      dark: [t.dark.background, t.dark.card, t.dark.primary, t.dark.accent, t.dark.sidebar, t.dark.foreground],
    },
  })),
};
writeFileSync(join(OUT, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");

// Spread report: the pack is only interesting if these are actually varied.
if (!QUIET) {
  const tally = (fn) => {
    const m = new Map();
    for (const t of themes) m.set(fn(t), (m.get(fn(t)) ?? 0) + 1);
    return [...m.entries()].sort((a, b) => b[1] - a[1]).map(([k, v]) => `${k}:${v}`).join("  ");
  };
  console.log(`built ${themes.length} themes -> landing/theme-pack/`);
  console.log(`  icons   ${tally((t) => t.icons.set)}`);
  console.log(`  radius  ${tally((t) => t.radius)}`);
  console.log(`  shadow  ${tally((t) => t.shadow ?? "default")}`);
  console.log(`  sans    ${new Set(themes.map((t) => t.fonts.sans)).size} distinct stacks`);
  console.log(`  mono    ${new Set(themes.map((t) => t.fonts.mono)).size} distinct stacks`);
  const files = readdirSync(OUT).length;
  console.log(`  files   ${files}`);
}

// ── gallery page (landing/themes.html -> even.dev/themes) ────────────────────
// Generated from the same data as the pack so the page can never drift from it.
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));

const cards = manifest.themes
  .map((t) => {
    const sw = (arr) => arr.map((c) => `<i style="background:${c}"></i>`).join("");
    const src = (t.author || "").replace(/^Inspired by /, "");
    return `<article class="tc" data-name="${esc((t.name + " " + src).toLowerCase())}">
  <header><h3>${esc(t.name)}</h3><span class="src">${esc(src)}</span></header>
  <div class="sws"><div class="sw" title="Light">${sw(t.swatch.light)}</div><div class="sw" title="Dark">${sw(t.swatch.dark)}</div></div>
  <p>${esc(t.description)}</p>
  <footer><span>${esc(t.sans)}</span><span>${esc(t.icons)}</span><span>r ${esc(t.radius)}</span><a href="/theme-pack/${t.id}.json" download>json</a></footer>
</article>`;
  })
  .join("\n");

const page = `<!doctype html>
<html lang="en">
<head>
<meta charset="UTF-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<meta property="og:type" content="website" />
<meta property="og:site_name" content="Even" />
<meta property="og:title" content="Even Theme Pack · ${manifest.count} themes from real design systems" />
<meta property="og:description" content="${manifest.count} themes for Even, each drawn from a real design system. Colors, fonts, icon set and shape across every surface. Download the pack and import it in one go." />
<meta property="og:url" content="https://even.dev/themes" />
<meta name="twitter:card" content="summary_large_image" />
<meta name="theme-color" content="#011423" />
<link rel="canonical" href="https://even.dev/themes" />
<link rel="icon" href="/favicon.ico?v=2" sizes="any" />
<link rel="icon" type="image/svg+xml" href="/favicon.svg" />
<title>Even Theme Pack · ${manifest.count} themes from real design systems</title>
<meta name="description" content="${manifest.count} themes for Even, each drawn from a real design system. Colors, fonts, icon set and shape across every surface." />
<link rel="preconnect" href="https://fonts.googleapis.com" />
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
<link href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,600;12..96,700;12..96,800&family=Hanken+Grotesk:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap" rel="stylesheet" />
<link rel="stylesheet" href="/even.css?v=20260629r15" />
<style>
  .th-head{padding-top:70px;padding-bottom:26px}
  .th-head h1{font-family:var(--font-display);font-weight:800;font-size:clamp(30px,5vw,46px);letter-spacing:-.03em;color:#eaf5ff;margin:0 0 10px}
  .th-head p{color:var(--muted);margin:0;max-width:64ch;line-height:1.65;font-size:16.5px}
  .th-cta{display:flex;gap:12px;flex-wrap:wrap;margin:24px 0 6px}
  .th-steps{display:grid;gap:10px;grid-template-columns:repeat(auto-fit,minmax(240px,1fr));margin:26px 0 8px}
  .th-step{border:1px solid var(--border);border-radius:12px;background:var(--bg-2);padding:14px 16px}
  .th-step b{display:block;color:#eaf5ff;font-size:13.5px;margin-bottom:4px}
  .th-step span{color:var(--muted);font-size:13px;line-height:1.55}
  .th-tools{display:flex;gap:10px;align-items:center;flex-wrap:wrap;margin:34px 0 16px;position:sticky;top:0;background:var(--bg);padding:12px 0;z-index:5}
  .th-tools input{flex:1;min-width:200px;background:var(--bg-2);border:1px solid var(--border);border-radius:999px;padding:9px 16px;color:var(--fg);font-family:var(--font-mono);font-size:13px;outline:0}
  .th-tools input:focus{border-color:var(--green-dim)}
  .th-count{font-family:var(--font-mono);font-size:12.5px;color:var(--muted-2)}
  .tgrid{display:grid;gap:14px;grid-template-columns:repeat(auto-fill,minmax(280px,1fr));padding-bottom:96px}
  .tc{border:1px solid var(--border);border-radius:14px;background:var(--bg-2);padding:15px 16px 13px;display:flex;flex-direction:column;gap:10px}
  .tc header{display:flex;align-items:baseline;gap:8px;justify-content:space-between}
  .tc h3{font-family:var(--font-display);font-weight:700;font-size:16px;color:#eaf5ff;margin:0;letter-spacing:-.01em}
  .tc .src{font-family:var(--font-mono);font-size:11px;color:var(--muted-2);text-align:right;flex:none;max-width:52%}
  .sws{display:grid;gap:6px}
  .sw{display:flex;height:26px;border-radius:7px;overflow:hidden;border:1px solid var(--border)}
  .sw i{flex:1}
  .tc p{color:var(--fg-soft);font-size:13.2px;line-height:1.55;margin:0;flex:1}
  .tc footer{display:flex;gap:8px;flex-wrap:wrap;align-items:center;font-family:var(--font-mono);font-size:10.5px;color:var(--muted-2);border-top:1px solid var(--border);padding-top:9px}
  .tc footer a{margin-left:auto;color:var(--green);text-decoration:none}
  .tc footer a:hover{text-decoration:underline}
  .th-note{color:var(--muted);font-size:13.5px;line-height:1.7;max-width:66ch;margin:0 0 10px}
</style>
</head>
<body>
<div class="grain"></div>
<header id="site-nav"></header>
<main class="wrap">
  <div class="th-head reveal">
    <span class="eyebrow">Theme pack</span>
    <h1>${manifest.count} themes, from real design systems.</h1>
    <p>Every one restyles <em>all</em> of Even, not just the accent color: the full light and dark palettes, the UI and terminal fonts, the icon set, corner radius, border weight, shadow language and control typography. They install through the normal custom-theme import, so nothing here is baked into the app.</p>
    <div class="th-cta">
      <a class="btn btn-primary" href="/theme-pack/even-themes.json" download>Download the pack</a>
      <a class="btn" href="/changelog">What is new in Even</a>
    </div>
  </div>

  <div class="th-steps reveal">
    <div class="th-step"><b>1 &middot; Download</b><span>Grab <code>even-themes.json</code> above. It holds all ${manifest.count}.</span></div>
    <div class="th-step"><b>2 &middot; Open Themes</b><span>In Even: Settings &rarr; Themes, then <em>Import themes</em>.</span></div>
    <div class="th-step"><b>3 &middot; Choose the file</b><span>Pick the pack. All ${manifest.count} land under Custom at once.</span></div>
  </div>

  <p class="th-note reveal">Prefer to cherry-pick? Every card links its own <code>.json</code>. Importing the pack again replaces those themes rather than duplicating them, so it is safe to re-download after an update. Themes are stored locally on your machine.</p>

  <div class="th-tools">
    <input id="q" type="search" placeholder="Search themes and sources…" autocomplete="off" spellcheck="false" />
    <span class="th-count" id="count">${manifest.count} themes</span>
  </div>

  <div class="tgrid" id="grid">
${cards}
  </div>
</main>
<footer id="site-footer"></footer>
<script type="application/ld+json">{"@context":"https://schema.org","@type":"CollectionPage","name":"Even Theme Pack","description":"${manifest.count} themes for Even, each drawn from a real design system. Colors, fonts, icon set and shape across every surface.","url":"https://even.dev/themes","isPartOf":{"@type":"WebSite","name":"Even","url":"https://even.dev/"}}</script>
<script src="/site.js?v=20260710r2"></script>
<script>
  (function () {
    var q = document.getElementById("q"), grid = document.getElementById("grid"), count = document.getElementById("count");
    var cards = [].slice.call(grid.children);
    q.addEventListener("input", function () {
      var term = q.value.trim().toLowerCase(), n = 0;
      cards.forEach(function (c) {
        var hit = !term || c.dataset.name.indexOf(term) !== -1;
        c.style.display = hit ? "" : "none";
        if (hit) n++;
      });
      count.textContent = n + (n === 1 ? " theme" : " themes");
    });
  })();
</script>
</body>
</html>
`;
writeFileSync(join(ROOT, "landing", "themes.html"), page);
if (!QUIET) console.log(`  gallery landing/themes.html`);
