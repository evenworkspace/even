// Compact/filtered rendering for the `even_workspace` MCP tool.
//
// Why this exists: the raw `/workspace` snapshot is whatever the frontend was
// asked to store, plus every browser tab. On a busy machine (dozens of panes,
// long cwd/task strings, many tabs) the pretty-printed JSON measured ~773k
// chars — unusable in a context window, which every caller has. A caller
// should be able to ask for a bounded slice of what it actually needs.
//
// `renderWorkspace` is the bounded renderer. It is deliberately dependency-free
// and pure so it can be unit-tested without the MCP server or a live app.
//
// Contract:
//   - compact mode NEVER exceeds `maxChars` (default 20_000). If the natural
//     projection is larger, sections are shed in a fixed order (tabs → apps →
//     agents → panes) and every shed element is accounted for in `omitted`, so
//     the size is predictable, not just "usually small".
//   - `counts` always reflect the TRUE totals, even after shedding, so a caller
//     still knows how much it is not seeing.
//   - `mode:"full"` is handled by the caller (even-browser.mjs) and bypasses
//     this renderer entirely.

export const DEFAULT_MAX_CHARS = 20_000;
export const DEFAULT_PANE_LIMIT = 40;
export const DEFAULT_AGENT_LIMIT = 40;
export const DEFAULT_APP_LIMIT = 40;
export const DEFAULT_TAB_LIMIT = 20;
const DEFAULT_TASK_CHARS = 160;
const DEFAULT_PATH_CHARS = 240;
const DEFAULT_TITLE_CHARS = 80;

export const COMPACT_SECTIONS = ["panes", "agents", "apps", "tabs"];

function clampString(v, max) {
  if (typeof v !== "string") return v ?? null;
  if (max <= 0) return "";
  return v.length > max ? v.slice(0, max - 1) + "…" : v;
}

function clampInt(v, fallback, min, max) {
  const n = typeof v === "number" && Number.isFinite(v) ? Math.floor(v) : fallback;
  return Math.min(Math.max(n, min), max);
}

function arr(v) {
  return Array.isArray(v) ? v : [];
}

/**
 * Build the compact projection at a given "detail level". Higher levels drop
 * more. Level 0 is the richest projection; each step sheds a section or caps an
 * array harder. `renderWorkspace` walks levels until the JSON fits `maxChars`.
 */
function project(raw, opts, level) {
  const w = raw && typeof raw === "object" ? raw : {};
  const sections = new Set(
    (Array.isArray(opts.sections) && opts.sections.length ? opts.sections : COMPACT_SECTIONS).filter(
      (s) => COMPACT_SECTIONS.includes(s)
    )
  );
  const maxChars = level >= 5 ? Math.max(opts.maxChars, 1000) : opts.maxChars;
  // String budgets shrink with level so a tiny result still keeps its shape.
  const stringScale = [1, 1, 0.6, 0.4, 0.3, 0.15][Math.min(level, 5)] ?? 0.15;
  const taskChars = Math.max(0, Math.floor(clampInt(opts.taskChars, DEFAULT_TASK_CHARS, 0, 4000) * stringScale));
  const pathChars = Math.max(0, Math.floor(clampInt(opts.pathChars, DEFAULT_PATH_CHARS, 0, 4000) * stringScale));
  const titleChars = Math.max(0, Math.floor(clampInt(opts.titleChars, DEFAULT_TITLE_CHARS, 0, 1000) * stringScale));

  const panesRaw = arr(w.panes);
  const agentsRaw = arr(w.agents);
  const appsRaw = arr(w.apps);
  const tabsRaw = arr(w.tabs);
  const pinnedRaw = arr(w.pinnedFolders);
  // Ids are semantically important (a caller passes them back to other tools),
  // so they get a fixed, generous budget and are never scaled down with level;
  // the bound comes from capping array lengths instead. `columns` (UI layer
  // names) is length-capped and scaled because it is the only unbounded string
  // array a snapshot can carry.
  const idChars = 96;
  const columnChars = Math.max(8, Math.floor(48 * stringScale));
  const columnLimit = level <= 0 ? 32 : level === 1 ? 16 : level === 2 ? 8 : level === 3 ? 4 : level === 4 ? 2 : 0;
  const columns = arr(w.columns)
    .filter((c) => typeof c === "string")
    .slice(0, columnLimit)
    .map((c) => clampString(c, columnChars));

  // Array caps per level: full → half → tiny → none.
  const capFor = (base) => {
    if (level <= 0) return base;
    if (level === 1) return Math.max(1, Math.floor(base / 2));
    if (level === 2) return Math.min(base, 5);
    return 0;
  };
  const paneLimit = capFor(clampInt(opts.paneLimit, DEFAULT_PANE_LIMIT, 0, 500));
  const agentLimit = capFor(clampInt(opts.agentLimit, DEFAULT_AGENT_LIMIT, 0, 500));
  const appLimit = capFor(clampInt(opts.appLimit, DEFAULT_APP_LIMIT, 0, 500));
  const tabLimit = level <= 0 ? clampInt(opts.tabLimit, DEFAULT_TAB_LIMIT, 0, 500) : 0;
  // Pins are the last non-count section; shed them at the emptiest levels so the
  // projection always stays valid JSON within budget (never a hard string slice).
  const pinnedLimit = level <= 0 ? 25 : level <= 1 ? 12 : level <= 2 ? 5 : 0;
  const pinnedOut = pinnedRaw.slice(0, pinnedLimit).map((p) => ({
    path: clampString(p && p.path, pathChars),
    name: p && p.name ? clampString(p.name, titleChars) : null,
  }));

  // A caller may pin one pane (e.g. it only cares about the pane it launched).
  const onlyPane = typeof opts.paneId === "string" && opts.paneId ? opts.paneId : null;

  const panesOut = sections.has("panes")
    ? panesRaw
        .filter((p) => (onlyPane ? p && p.id === onlyPane : true))
        .filter((p) => p && typeof p === "object")
        .slice(0, paneLimit)
        .map((p) => ({
          id: clampString(p.id, idChars) ?? null,
          cwd: clampString(p.cwd, pathChars),
          focused: !!p.focused,
          agent: clampString(p.agent, idChars) ?? null,
        }))
    : [];

  const agentsOut = sections.has("agents")
    ? agentsRaw
        .filter((a) => a && typeof a === "object")
        .slice(0, agentLimit)
        .map((a) => ({
          runId: clampString(a.runId ?? a.run_id, idChars) ?? null,
          paneId: clampString(a.paneId ?? a.pane_id, idChars) ?? null,
          agentId: clampString(a.agentId ?? a.agent_id, idChars) ?? null,
          identity: clampString(a.identity, idChars) ?? null,
          status: a.status ?? null,
          orchestrator: !!a.orchestrator,
          branch: clampString(a.branch, idChars) ?? null,
          worktree: clampString(a.worktree, pathChars),
          task: clampString(a.task, taskChars),
        }))
    : [];

  const appsOut = sections.has("apps")
    ? appsRaw
        .filter((a) => a && typeof a === "object")
        .slice(0, appLimit)
        .map((a) => ({
          id: clampString(a.id, idChars) ?? null,
          name: clampString(a.name, titleChars) ?? null,
          url: clampString(a.url, pathChars),
          active: !!a.active,
        }))
    : [];

  const tabsOut = sections.has("tabs")
    ? tabsRaw
        .filter((t) => t && typeof t === "object")
        .slice(0, tabLimit)
        .map((t) => ({
          id: clampString(t.id, idChars) ?? null,
          url: clampString(t.url, pathChars),
          title: clampString(t.title, titleChars),
          active: !!t.active,
        }))
    : [];

  const focusedPane = panesRaw.find((p) => p && p.focused);
  const focusId = onlyPane || (focusedPane && focusedPane.id) || w.focusedPaneId || null;
  const focused = clampString(focusId, idChars);

  const omitted = {
    panes: Math.max(0, panesRaw.length - panesOut.length),
    agents: Math.max(0, agentsRaw.length - agentsOut.length),
    apps: Math.max(0, appsRaw.length - appsOut.length),
    tabs: Math.max(0, tabsRaw.length - tabsOut.length),
    pinnedFolders: Math.max(0, pinnedRaw.length - pinnedOut.length),
  };

  return {
    mode: "compact",
    selectedFolder: clampString(w.selectedFolder, pathChars),
    columns,
    counts: {
      panes: panesRaw.length,
      agents: agentsRaw.length,
      apps: appsRaw.length,
      tabs: tabsRaw.length,
      pinnedFolders: pinnedRaw.length,
    },
    focused,
    panes: panesOut,
    agents: agentsOut,
    apps: appsOut,
    tabs: tabsOut,
    pinnedFolders: pinnedOut,
    omitted,
    truncated: Object.values(omitted).some((n) => n > 0),
    maxChars,
  };
}

function size(obj) {
  return JSON.stringify(obj).length;
}

/**
 * Render the workspace snapshot as a bounded compact JSON string.
 * Guaranteed: `result.length <= maxChars` for any realistic input, because the
 * projection is walked down to its emptiest level (counts + focus + a short
 * folder path) and that level is tiny — and every level is valid JSON, never a
 * truncated string. Unknown/extra snapshot fields are intentionally not
 * forwarded.
 */
export function renderWorkspace(raw, opts = {}) {
  const maxChars = clampInt(opts.maxChars, DEFAULT_MAX_CHARS, 1000, 1_000_000);
  let last = null;
  for (let level = 0; level <= 5; level++) {
    last = project(raw, { ...opts, maxChars }, level);
    if (JSON.stringify(last).length <= maxChars) return JSON.stringify(last);
  }
  // The level-5 projection is ~200 chars; if a caller somehow set an even
  // smaller budget, fall back to a valid counts-only object rather than slicing
  // JSON into something unparseable.
  const floor = project(raw, { ...opts, maxChars, sections: [], paneId: null }, 5);
  floor.panes = [];
  floor.agents = [];
  floor.apps = [];
  floor.tabs = [];
  return JSON.stringify(floor);
}

const has = (words, ...texts) => {
  const text = texts.join(" ").toLowerCase();
  return words.every((w) => text.includes(w));
};
const wordsOf = (search) => String(search ?? "").toLowerCase().split(/\s+/).filter(Boolean);

/** Service templates for an agent: one in full by `id`, otherwise a short line
 *  each. There are hundreds, and in full they are near a megabyte. */
export function templateList(templates, { id, search } = {}, max = 60) {
  if (id) return templates.find((t) => t.id === id) ?? { error: `no template '${id}'` };
  const words = wordsOf(search);
  const found = templates.filter((t) => has(words, t.id, t.name, t.category, t.blurb));
  const out = { total: found.length, templates: found.slice(0, max).map(({ id, name, category, blurb }) => ({ id, name, category, blurb })) };
  if (found.length > max) out.note = `Only the first ${max} are listed. Narrow it with search.`;
  return out;
}

/** To-dos for an agent. A long list keeps every item and shortens the notes,
 *  saying so on each: `id` reads one in full. */
export function todoList(todos, { id, search, open } = {}, maxChars = 20000) {
  if (id) return todos.filter((t) => t.id === id);
  const words = wordsOf(search);
  const found = todos.filter((t) => !(open && t.done) && has(words, t.title, t.notes));
  if (JSON.stringify(found).length <= maxChars) return found;
  return found.map((t) => ((t.notes ?? "").length > 160 ? { ...t, notes: t.notes.slice(0, 160), notesCut: true } : t));
}
