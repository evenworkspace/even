// Per-workspace browser history: a deduped, most-recent-first list of pages
// visited in each workspace (Space). BrowserPane records visits from its
// navigation poll; the History dropdown and the address-bar autosuggest read
// them, scoped to the active workspace. Chrome/Brave import populates a
// workspace's history via importHistory().

import { useEffect, useState } from "react";
import { DEFAULT_WS_ID } from "@/lib/workspaces";
import { loadHistoryFile, saveHistoryFile, saveHistoryFileIfAbsent } from "@/lib/historyFile";

export interface Visit {
  url: string;
  title: string;
  ts: number;
}

const KEY = "even.browser.history.v2";
const OLD_KEY = "termem.browser.history.v1"; // pre-workspace flat list
const MAX = 1500;
// MAX is PER WORKSPACE, and Spaces are cheap to create — 16 of them means up to
// 24,000 visits, which is how this key grew to 4.4 MB and consumed the whole
// origin quota, silently breaking every other localStorage write in the app
// (theme imports, layouts, bookmarks). Cap the total too, dropping the globally
// oldest visits first so a Space you actually use keeps its history.
const MAX_TOTAL = 4000;
type Store = Record<string, Visit[]>; // workspaceId -> visits (most recent first)

/** Trim the store to MAX per workspace AND MAX_TOTAL overall. */
function trim(store: Store): Store {
  const out: Store = {};
  let total = 0;
  for (const [ws, visits] of Object.entries(store)) {
    const capped = visits.slice(0, MAX);
    out[ws] = capped;
    total += capped.length;
  }
  if (total <= MAX_TOTAL) return out;
  // Over budget: keep the newest MAX_TOTAL visits across every workspace.
  const flat: { ws: string; v: Visit }[] = [];
  for (const [ws, visits] of Object.entries(out)) for (const v of visits) flat.push({ ws, v });
  flat.sort((a, b) => b.v.ts - a.v.ts);
  const kept: Store = {};
  for (const ws of Object.keys(out)) kept[ws] = [];
  for (const { ws, v } of flat.slice(0, MAX_TOTAL)) kept[ws].push(v);
  // Drop workspaces left with nothing rather than keeping empty keys forever.
  for (const ws of Object.keys(kept)) if (!kept[ws].length) delete kept[ws];
  return kept;
}

function parseStore(raw: string | null): Store | null {
  if (!raw) return null;
  try {
    const o = JSON.parse(raw);
    if (o && typeof o === "object" && !Array.isArray(o)) return o as Store;
  } catch {
    /* corrupt: treated as absent */
  }
  return null;
}

/** The pre-file localStorage copy (or the even older flat list), read once to
 *  migrate it into the file. */
function loadLegacy(): Store | null {
  try {
    const cur = parseStore(localStorage.getItem(KEY));
    if (cur) return cur;
    // The old global history belongs to the Default workspace.
    const old = JSON.parse(localStorage.getItem(OLD_KEY) || "[]");
    if (Array.isArray(old) && old.length) return { [DEFAULT_WS_ID]: old };
  } catch {
    /* ignore */
  }
  return null;
}

function dropLegacy() {
  try {
    localStorage.removeItem(KEY);
    localStorage.removeItem(OLD_KEY);
  } catch {
    /* ignore */
  }
}

/** Union of two stores: one entry per url per Space, the newer visit winning
 *  (but keeping a title the newer one lacks). Most recent first. */
function merge(a: Store, b: Store): Store {
  const out: Store = {};
  for (const ws of new Set([...Object.keys(a), ...Object.keys(b)])) {
    const byUrl = new Map<string, Visit>();
    for (const v of [...(a[ws] || []), ...(b[ws] || [])]) {
      const prev = byUrl.get(v.url);
      if (!prev) byUrl.set(v.url, v);
      else if (v.ts > prev.ts) byUrl.set(v.url, v.title ? v : { ...v, title: prev.title });
    }
    out[ws] = [...byUrl.values()].sort((x, y) => y.ts - x.ts);
  }
  return out;
}

// History lives in ~/.even/browser-history.json (see historyFile.ts), not
// localStorage, whose 5 MiB per-origin cap it used to eat. Reading the file is
// async, but every caller here is synchronous, so the cache starts empty and is
// hydrated a moment after load. Visits recorded before that are merged in, and
// nothing is written until hydration finishes, so an early save can never
// clobber the file with a near-empty store.
let cache: Store = {};
let hydrated = false;
// Spaces cleared or deleted before hydration, so the file copy does not bring
// their history back.
const clearedEarly = new Set<string>();
const subs = new Set<() => void>();

function emit() {
  subs.forEach((s) => s());
}

// Saves are queued so an older snapshot can never land after a newer one.
let writing: Promise<void> = Promise.resolve();
function persist() {
  if (!hydrated) return; // hydrate() persists the merged store when it lands
  const json = JSON.stringify(cache);
  writing = writing
    .then(() => saveHistoryFile(json))
    .catch((e) => console.warn("[history] save failed", e));
}

async function hydrate(): Promise<void> {
  let file = parseStore(await loadHistoryFile());
  if (!file) {
    // First run with the file: migrate the localStorage copy, but only if no
    // file exists, so a stale browser copy never overwrites newer history.
    const legacy = loadLegacy();
    if (legacy) {
      const wrote = await saveHistoryFileIfAbsent(JSON.stringify(trim(legacy)));
      file = wrote ? legacy : (parseStore(await loadHistoryFile()) ?? legacy);
    }
  }
  // The file is authoritative now; the browser copy would only cost quota.
  dropLegacy();
  const base = { ...(file || {}) };
  for (const ws of clearedEarly) delete base[ws];
  const early = Object.keys(cache).length > 0 || clearedEarly.size > 0;
  cache = trim(merge(base, cache));
  hydrated = true;
  if (early) persist();
  emit();
}

/** Resolves once the file has been read (or given up on after retries). If it
 *  never loads, history works for the session but is not saved, which beats
 *  overwriting a file we could not read. */
export const historyReady: Promise<void> = (async () => {
  for (let attempt = 0; ; attempt++) {
    try {
      await hydrate();
      return;
    } catch (e) {
      if (attempt >= 4) {
        console.warn("[history] could not load history file", e);
        return;
      }
      await new Promise((r) => setTimeout(r, 500 * 2 ** attempt));
    }
  }
})();

// Visits arrive in bursts (a navigation, then its title, then an SPA retitling
// itself), and every persist re-serializes the whole store, about a megabyte,
// on the UI thread. Coalesce recorded visits into one write a moment later;
// flush on pagehide so a quit loses nothing.
let persistTimer: ReturnType<typeof setTimeout> | undefined;
function schedulePersist() {
  if (persistTimer !== undefined) return;
  persistTimer = setTimeout(() => {
    persistTimer = undefined;
    persist();
  }, 2000);
}
function flushPersist() {
  if (persistTimer === undefined) return;
  clearTimeout(persistTimer);
  persistTimer = undefined;
  persist();
}
if (typeof window !== "undefined") window.addEventListener("pagehide", flushPersist);

const listOf = (wsId: string): Visit[] => cache[wsId] || [];

/** Record (or bubble up) a visit in a workspace. Same URL kept once, moved to
 *  the top with its latest title/time. */
export function recordVisit(wsId: string, url: string, title: string): void {
  if (!url || url === "about:blank" || !/^https?:\/\//i.test(url)) return;
  const cur = listOf(wsId);
  const idx = cur.findIndex((v) => v.url === url);
  const prevTitle = idx >= 0 ? cur[idx].title : "";
  const entry: Visit = { url, title: title || prevTitle || "", ts: Date.now() };
  if (idx === 0 && cur[0].title === entry.title) {
    cur[0] = entry; // same page on top, no new title — just refresh ts, no churn
    schedulePersist();
    return;
  }
  const next = idx >= 0 ? cur.filter((_, i) => i !== idx) : cur;
  cache = trim({ ...cache, [wsId]: [entry, ...next] });
  schedulePersist();
  emit();
}

/** Bulk add (Chrome/Brave import). Items oldest-last; skips dupes. */
export function importHistory(wsId: string, items: { url: string; title?: string }[]): void {
  const cur = listOf(wsId);
  const seen = new Set(cur.map((v) => v.url));
  const now = Date.now();
  const add: Visit[] = [];
  // items come newest-first from the importer; keep that order, drop into a band
  // just below existing entries with descending timestamps.
  items.forEach((it, i) => {
    if (it.url && /^https?:\/\//i.test(it.url) && !seen.has(it.url)) {
      seen.add(it.url);
      add.push({ url: it.url, title: it.title || "", ts: now - i });
    }
  });
  if (add.length) {
    cache = trim({ ...cache, [wsId]: [...cur, ...add] });
    persist();
    emit();
  }
}

export function clearHistory(wsId: string): void {
  if (!hydrated) clearedEarly.add(wsId);
  cache = { ...cache, [wsId]: [] };
  persist();
  emit();
}

/** Delete a workspace's entire history (used when its Space is removed). Unlike
 *  clearHistory, this drops the key so nothing for the Space lingers. */
export function dropWorkspaceHistory(wsId: string): void {
  if (!hydrated) clearedEarly.add(wsId); // the file may still hold it
  if (!(wsId in cache)) return;
  const next = { ...cache };
  delete next[wsId];
  cache = next;
  persist();
  emit();
}

// Deleting a Space wipes its history along with everything else (see
// workspaces.remove, which broadcasts this event).
if (typeof window !== "undefined") {
  window.addEventListener("even:browser-space-removed", (e) =>
    dropWorkspaceHistory((e as CustomEvent<string>).detail)
  );
}

export function removeVisit(wsId: string, url: string, ts: number): void {
  const next = listOf(wsId).filter((v) => !(v.url === url && v.ts === ts));
  if (next.length !== listOf(wsId).length) {
    cache = { ...cache, [wsId]: next };
    persist();
    emit();
  }
}

function host(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return "";
  }
}

/** Address-bar autosuggest: rank a workspace's history by how the query matches
 *  (host prefix > url prefix > host/title contains), most-recent as tiebreak. */
export function suggestHistory(wsId: string, query: string, limit = 8): Visit[] {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const scored: { v: Visit; s: number }[] = [];
  for (const v of listOf(wsId)) {
    const h = host(v.url).toLowerCase();
    const u = v.url.toLowerCase();
    const t = (v.title || "").toLowerCase();
    let s = -1;
    if (h.startsWith(q)) s = 0;
    else if (u.startsWith(q) || u.startsWith("https://" + q) || u.startsWith("http://" + q)) s = 1;
    else if (h.includes(q)) s = 2;
    else if (t.includes(q)) s = 3;
    else if (u.includes(q)) s = 4;
    if (s >= 0) scored.push({ v, s });
  }
  scored.sort((a, b) => a.s - b.s || b.v.ts - a.v.ts);
  return scored.slice(0, limit).map((x) => x.v);
}

export function useHistory(wsId: string): Visit[] {
  const [list, setList] = useState<Visit[]>(() => listOf(wsId));
  useEffect(() => {
    const s = () => setList(listOf(wsId));
    subs.add(s);
    s();
    return () => {
      subs.delete(s);
    };
  }, [wsId]);
  return list;
}
