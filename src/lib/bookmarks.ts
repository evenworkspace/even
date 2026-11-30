// Per-workspace bookmarks. Each workspace ("Space") has its own list, so a
// work space and a personal space keep separate bookmarks. BrowserPane's star
// toggles the current page; the BookmarksMenu reads them via useBookmarks().
// Chrome/Brave import populates a workspace's list via importBookmarks().

import { useEffect, useState } from "react";

export interface Bookmark {
  url: string;
  title: string;
  ts: number;
}

const KEY = "even.browser.bookmarks.v1";
type Store = Record<string, Bookmark[]>; // workspaceId -> bookmarks

function load(): Store {
  try {
    const o = JSON.parse(localStorage.getItem(KEY) || "{}");
    return o && typeof o === "object" ? (o as Store) : {};
  } catch {
    return {};
  }
}

let cache: Store = load();
const subs = new Set<() => void>();

function emit() {
  subs.forEach((s) => s());
}
function persist() {
  try {
    localStorage.setItem(KEY, JSON.stringify(cache));
  } catch {
    /* quota / private mode — ignore */
  }
}

const listOf = (wsId: string): Bookmark[] => cache[wsId] || [];

export function isBookmarked(wsId: string, url: string): boolean {
  return listOf(wsId).some((b) => b.url === url);
}

export function addBookmark(wsId: string, url: string, title: string): void {
  if (!url || url === "about:blank" || !/^https?:\/\//i.test(url) || isBookmarked(wsId, url)) return;
  cache = { ...cache, [wsId]: [{ url, title: title || "", ts: Date.now() }, ...listOf(wsId)] };
  persist();
  emit();
}

export function removeBookmark(wsId: string, url: string): void {
  const next = listOf(wsId).filter((b) => b.url !== url);
  if (next.length !== listOf(wsId).length) {
    cache = { ...cache, [wsId]: next };
    persist();
    emit();
  }
}

export function toggleBookmark(wsId: string, url: string, title: string): void {
  if (isBookmarked(wsId, url)) removeBookmark(wsId, url);
  else addBookmark(wsId, url, title);
}

// Bulk add (Chrome/Brave import). Skips dupes; newest first.
export function importBookmarks(wsId: string, items: { url: string; title?: string }[]): void {
  const existing = new Set(listOf(wsId).map((b) => b.url));
  const add = items
    .filter((i) => i.url && /^https?:\/\//i.test(i.url) && !existing.has(i.url))
    .map((i) => ({ url: i.url, title: i.title || "", ts: Date.now() }));
  if (add.length) {
    cache = { ...cache, [wsId]: [...add, ...listOf(wsId)] };
    persist();
    emit();
  }
}

/** Delete a workspace's entire bookmark list (used when its Space is removed). */
export function dropWorkspaceBookmarks(wsId: string): void {
  if (!(wsId in cache)) return;
  const next = { ...cache };
  delete next[wsId];
  cache = next;
  persist();
  emit();
}

// Deleting a Space wipes its bookmarks too (workspaces.remove broadcasts this).
if (typeof window !== "undefined") {
  window.addEventListener("even:browser-space-removed", (e) =>
    dropWorkspaceBookmarks((e as CustomEvent<string>).detail)
  );
}

export function useBookmarks(wsId: string): Bookmark[] {
  const [list, setList] = useState<Bookmark[]>(() => listOf(wsId));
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
