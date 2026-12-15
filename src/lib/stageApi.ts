// Disk bookmarks for the stage. The Rust side owns the file
// (~/.even/ea/stage-bookmarks.json) so the assistant's ea_stage_find tool
// searches the same items the chat saved.

import { invoke } from "@tauri-apps/api/core";
import { emit as emitEvent, listen } from "@tauri-apps/api/event";
import { useSyncExternalStore } from "react";
import { IS_ASSISTANT_WINDOW } from "@/lib/assistantWindow";
import { normalizeBookmarks, type StageBookmark, type StageItem } from "@/lib/stage";

let list: StageBookmark[] = [];
let started = false;
const subs = new Set<() => void>();

function emit() {
  subs.forEach((fn) => fn());
}

function replace(saved: StageBookmark) {
  const i = list.findIndex((b) => b.id === saved.id);
  if (i < 0) list = [saved, ...list];
  else {
    const next = list.slice();
    next[i] = saved;
    list = next;
  }
  emit();
}

// Saved or removed in the other window (the assistant in its own one).
const CHANGED = "ea-stage-bookmarks-changed";
const told = () => void Promise.resolve().then(() => emitEvent(CHANGED, IS_ASSISTANT_WINDOW)).catch(() => {});

export function startStageBookmarks() {
  if (started) return;
  started = true;
  load();
  void Promise.resolve()
    .then(() => listen<boolean>(CHANGED, (e) => e.payload !== IS_ASSISTANT_WINDOW && load()))
    .catch(() => {});
}

function load() {
  void invoke<StageBookmark[]>("ea_stage_bookmarks")
    .then((items) => {
      list = normalizeBookmarks(items);
      emit();
    })
    .catch(() => {});
}

/** Outside React (the phone relay): the current list and a change hook. */
export function stageBookmarksNow(): StageBookmark[] {
  startStageBookmarks();
  return list;
}

export function subscribeStageBookmarks(fn: () => void): () => void {
  subs.add(fn);
  return () => void subs.delete(fn);
}

export function useStageBookmarks(): StageBookmark[] {
  startStageBookmarks();
  return useSyncExternalStore(
    (fn) => {
      subs.add(fn);
      return () => void subs.delete(fn);
    },
    () => list,
    () => list,
  );
}

export async function saveStageBookmark(item: StageItem): Promise<void> {
  const saved = await invoke<StageBookmark>("ea_stage_bookmark_save", { item });
  replace(saved);
  told();
}

export async function removeStageBookmark(id: string): Promise<void> {
  await invoke("ea_stage_bookmark_remove", { id });
  list = list.filter((b) => b.id !== id);
  emit();
  told();
}

/** `base`: see saveTextFile in api.ts. */
export function stageWriteFile(path: string, content: string, base: string | null): Promise<void> {
  return invoke("ea_stage_write_file", { path, content, base });
}

export function stageReadMedia(path: string): Promise<{ mime: string; base64: string }> {
  return invoke("ea_stage_read_media", { path });
}
