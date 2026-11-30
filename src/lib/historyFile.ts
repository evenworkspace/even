import { invoke } from "@tauri-apps/api/core";

// Browser history on disk (~/.even/browser-history.json), written atomically by
// Rust. It replaced localStorage, where the history was the biggest tenant of
// WebKit's 5 MiB per-origin cap, and past that cap every other setting in the
// app silently stopped saving.

/** The raw JSON, or null before the first save. */
export function loadHistoryFile(): Promise<string | null> {
  return invoke<string | null>("browser_history_load");
}

export function saveHistoryFile(json: string): Promise<void> {
  return invoke("browser_history_save", { json });
}

/** Writes only when no file exists yet (localStorage migration). */
export function saveHistoryFileIfAbsent(json: string): Promise<boolean> {
  return invoke<boolean>("browser_history_save_if_absent", { json });
}
