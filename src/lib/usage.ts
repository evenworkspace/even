// How often each part of Even is used: plain counts, kept in memory.
//
// Cheap on purpose. One passive listener for clicks, a number per name, and at
// most one small message to the backend a minute, only when something was
// counted; the backend adds them up and sends one event every few minutes.
//
// Only names written in Even's own code are counted. A control that carries
// something of the user's in its name (a saved start, an app) counts under the
// family it belongs to, and one that is not known here is not counted at all.
import { invoke } from "@tauri-apps/api/core";
import { UI_FAMILIES, UI_NAMES } from "@/lib/usageNames";

const EVERY_MS = 60_000;
const MAX_NAMES = 400;
const names = new Set<string>(UI_NAMES);
const counts = new Map<string, number>();
let timer: ReturnType<typeof setTimeout> | undefined;

/** The name a control is counted under, or null. */
export function usageName(ui: string): string | null {
  if (names.has(ui)) return ui;
  return UI_FAMILIES.find((f) => ui.startsWith(`${f}-`)) ?? null;
}

/** A command's name: what it is, without which of the user's things it opens. */
export const commandName = (id: string, known: (id: string) => boolean) => (known(id) ? id.toLowerCase() : /^(model|space|run|start|theme|app):/.exec(id)?.[1] ?? null);

export function count(name: string) {
  if (!counts.has(name) && counts.size >= MAX_NAMES) return;
  counts.set(name, (counts.get(name) ?? 0) + 1);
  timer ??= setTimeout(flushUsage, EVERY_MS);
}

export function flushUsage() {
  clearTimeout(timer);
  timer = undefined;
  if (!counts.size) return;
  const now = Object.fromEntries(counts);
  counts.clear();
  void invoke("telemetry_usage", { counts: now }).catch(() => {});
}

/** Count clicks on Even's own controls. A click of the assistant's (or of
 *  another agent's) is not the user's, and is counted apart. */
export function startUsage() {
  const click = (e: MouseEvent) => {
    const el = (e.target as Element | null)?.closest?.("[data-even-ui]");
    const name = el && usageName(el.getAttribute("data-even-ui") ?? "");
    if (name) count(`${e.isTrusted ? "ui" : "agent_ui"}.${name}`);
  };
  document.addEventListener("click", click, { capture: true, passive: true });
  document.addEventListener("visibilitychange", () => document.hidden && flushUsage());
  window.addEventListener("pagehide", flushUsage);
}
