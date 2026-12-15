// The commands that act on the assistant, and the ones made from what the user
// has: their models, apps, browser Spaces, themes and coding agents. The rest
// is handled where it lives (App, BrowserPane, SettingsMenu).

import { useEffect, useState } from "react";
import { agentModels, detectAgents } from "@/lib/agentPackages";
import { listThreads } from "@/lib/agentThreads";
import { compactChat, getActiveThread, mergeThreads, setActiveThread } from "@/lib/agentChatStore";
import { agentLabel, CODING_AGENTS } from "@/lib/codingAgents";
import { listApps } from "@/lib/apps";
import { IS_ASSISTANT_WINDOW } from "@/lib/assistantWindow";
import { getBypass, setBypass, subscribeBypass } from "@/lib/bypass";
import { EA_ID, eaConfigGet, eaConfigSet, getMode, setMode } from "@/lib/ea";
import { isSideChat } from "@/lib/eaChats";
import { comboLabel, emitShortcut, searchCommands, SHORTCUTS, USER_ONLY, type ShortcutDef } from "@/lib/shortcuts";
import { describe, findStart, lastSetup, listStarts, requestStart } from "@/lib/starts";
import { allThemes, setActiveTheme } from "@/lib/themes/engine";
import { listSpaces } from "@/lib/workspaces";

const ui = (id: string) => document.querySelector<HTMLElement>(`[data-even-ui="${id}"]`);

/** A control of the assistant, once its view is drawn. */
async function wait(id: string): Promise<HTMLElement | null> {
  for (let i = 0; i < 40; i++) {
    const el = ui(id);
    if (el) return el;
    await new Promise((r) => setTimeout(r, 25));
  }
  return null;
}

/** Commands that only make sense for what is on screen: pressed elsewhere,
 *  they do not take the user to the assistant. */
const STAYS = new Set(["ea-stop", "ea-compact", "ea-bypass", "ea-next-model", "ea-prev-model"]);

const PANELS: Record<string, string> = {
  "ea-chats": "chats",
  "ea-routines": "routines",
  "ea-missions": "missions",
  "ea-companies": "companies",
  "ea-memory": "memory",
};

/** The one `by` steps away, round and round. */
export function step<T>(list: readonly T[], at: number, by: 1 | -1): T | undefined {
  if (!list.length) return undefined;
  if (at < 0) return by > 0 ? list[0] : list[list.length - 1];
  return list[(at + by + list.length) % list.length];
}

async function stepChat(by: 1 | -1) {
  // In the order of the side bar: the main chat, then the newest.
  const all = mergeThreads(EA_ID, await listThreads(EA_ID).catch(() => []));
  const keys = [EA_ID, ...all.map((t) => t.key).filter(isSideChat)];
  const to = step(keys, keys.indexOf(getActiveThread(EA_ID)), by);
  if (to) setActiveThread(EA_ID, to);
}

async function stepModel(by: 1 | -1) {
  const [cfg, catalog] = await Promise.all([eaConfigGet(), agentModels(EA_ID)]);
  const agent = catalog.find((a) => a.agent === cfg.agent) ?? catalog.find((a) => a.models.length > 0);
  if (!agent) return;
  const at = cfg.agent === agent.agent ? agent.models.findIndex((m) => m.id === (cfg.model ?? "")) : 0;
  const to = step(agent.models, at, by);
  if (to) await eaConfigSet({ agent: agent.agent, model: to.id });
}

/** Wait for the backend's answer once, so the first press turns it the right way. */
let bypassKnown: Promise<void> | null = null;
async function flipBypass() {
  bypassKnown ??= new Promise((r) => {
    const un = subscribeBypass(() => (un(), r()));
    setTimeout(() => (un(), r()), 300);
  });
  await bypassKnown;
  const s = getBypass();
  if (!s.locked) await setBypass(!s.enabled);
}

/** Run a command of the assistant in this window. False when it is not one. */
export function runAssistantCommand(id: string): boolean {
  if (!id.startsWith("ea-")) return false;
  void run(id).catch((e) => console.error(`${id}:`, e));
  return true;
}

async function run(id: string) {
  if (!IS_ASSISTANT_WINDOW && getMode() !== "assistant" && !STAYS.has(id)) setMode("assistant");
  switch (id) {
    case "ea-focus":
      return (await wait("ea-composer"))?.focus();
    case "ea-new-chat":
      (await wait("ea-new-chat"))?.click();
      // A new chat is on screen already: the button is off, typing still works.
      return (await wait("ea-composer"))?.focus();
    case "ea-model":
      return (await wait("ea-model"))?.click();
    case "ea-attach":
      return (await wait("ea-attach"))?.click();
    case "ea-stage":
      return (await wait("ea-stage-toggle"))?.click();
    case "ea-sidebar":
      return (await wait("ea-sidebar"))?.click();
    case "ea-stop":
      return ui("ea-stop")?.click();
    case "ea-next-chat":
      return stepChat(1);
    case "ea-prev-chat":
      return stepChat(-1);
    case "ea-next-model":
      return stepModel(1);
    case "ea-prev-model":
      return stepModel(-1);
    case "ea-compact":
      return compactChat(getActiveThread(EA_ID));
    case "ea-bypass":
      return flipBypass();
  }
  const panel = PANELS[id];
  if (!panel) return;
  const button = await wait("ea-sidebar");
  const open = ui("ea-sidebar-panel");
  const tab = ui(`ea-sidebar-${panel}`);
  // On screen already: the same key closes it.
  if (open && tab?.getAttribute("aria-selected") === "true") return button?.click();
  if (!open) button?.click();
  (await wait(`ea-sidebar-${panel}`))?.click();
}

/** Browser commands worth showing the browser for when it is not on screen. */
export const BROWSER_SHOWS: ReadonlySet<string> = new Set(["browser-address", "browser-new-tab", "browser-bookmarks", "browser-history", "browser-downloads"]);

/** Press Deny on the approval on screen. There is no key for approving: a card
 *  can come up the moment the key is pressed, and nobody has read that one. */
export const denyShownGate = () => ui("gate-deny")?.click();

// ---- the user's own things ----

/** The project on screen. */
const project = (): string | undefined => {
  try {
    return localStorage.getItem("termem.activeCwd.v1") || undefined;
  } catch {
    return undefined;
  }
};

const own = (id: string, group: string, label: string): ShortcutDef => ({ id, group, label, mods: [], key: "" });

/** Models, apps, Spaces, themes and coding agents, as commands. */
export async function ownCommands(apps: { id: string; name: string }[]): Promise<ShortcutDef[]> {
  const [catalog, agents] = await Promise.all([agentModels(EA_ID).catch(() => []), detectAgents().catch(() => [])]);
  const installed = new Set(agents.filter((a) => a.present).map((a) => a.id));
  return [
    ...catalog.flatMap((a) =>
      a.models.map((m) => own(`model:${a.agent}:${m.id}`, "Assistant models", `${agentLabel(a.agent)}: ${m.label}`)),
    ),
    ...apps.map((a) => own(`app:${a.id}`, "Your apps", `Open ${a.name}`)),
    ...listSpaces().map((s) => own(`space:${s.id}`, "Browser Spaces", `Space: ${s.name}`)),
    ...listStarts(project()).map((s) => own(`start:${s.id}`, "Your starts", `${s.name} (${describe(s)})`)),
    ...CODING_AGENTS.filter((a) => installed.has(a.id) && a.capabilities.launch).map((a) => own(`run:${a.id}`, "Coding agents", `${a.label} in a new terminal`)),
    ...allThemes().map((t) => own(`theme:${t.id}`, "Themes", `Theme: ${t.name}`)),
  ];
}

/** They are asked for when a list of commands opens: the models come from the
 *  agents themselves, and that takes a moment. */
export function useOwnCommands(on: boolean): ShortcutDef[] {
  const [list, setList] = useState<ShortcutDef[]>([]);
  useEffect(() => {
    if (!on) return;
    let live = true;
    void ownCommands(listApps()).then((l) => live && setList(l));
    return () => void (live = false);
  }, [on]);
  return list;
}

/** Even's commands for agents (ui_control.js asks for this by name): the same
 *  list the command palette has, without what only the user may run. */
let ownNow: ShortcutDef[] | null = null;
let looking = false;
let askedAt = 0;
/** Less than ui_control.rs waits, so it always hears a real answer. The coding
 *  agents are asked for their models, and just after a start that takes longer. */
const OWN_WAIT_MS = 2500;
const LIST_MAX = 150;
const forAgents = (): ShortcutDef[] => {
  const mine = ownNow ?? [];
  const isModel = (c: ShortcutDef) => c.id.startsWith("model:");
  // The models come last: there can be hundreds, and the list has an end.
  return [...SHORTCUTS, ...mine.filter((c) => !isModel(c)), ...mine.filter(isModel)].filter((c) => !USER_ONLY[c.id]);
};

/** Look up the user's own things again, one look at a time. True while the
 *  first look is worth waiting for. */
function lookUp(): boolean {
  askedAt ||= Date.now();
  if (!looking) {
    looking = true;
    void ownCommands(listApps())
      .then((l) => (ownNow = l))
      .catch(() => (ownNow ??= []))
      .finally(() => (looking = false));
  }
  return ownNow === null && Date.now() - askedAt < OWN_WAIT_MS;
}

type Listed = { id: string; does: string; group: string; key?: string } | { note: string };
export const agentCommands = {
  /** "loading" while the user's own things are being looked up the first time. */
  list(query: string): "loading" | Listed[] {
    if (lookUp()) return "loading";
    const found = searchCommands(forAgents(), query, LIST_MAX + 1);
    const out: Listed[] = found.slice(0, LIST_MAX).map((c) => ({ id: c.id, does: c.label, group: c.group, key: comboLabel(c) || undefined }));
    if (found.length > LIST_MAX) out.push({ note: `Only the first ${LIST_MAX} are listed. Narrow it with search.` });
    if (ownNow === null) out.push({ note: "The user's models, apps, Spaces, themes and agents are still being looked up. Ask again in a moment for those." });
    return out;
  },
  run(id: string): string {
    // Even's own commands need no looking up.
    if (!forAgents().some((c) => c.id === id)) {
      if (ownNow !== null) return "no such command";
      return lookUp() ? "loading" : "Even is still looking up the user's own commands. Try again in a moment";
    }
    // After the answer: what it does may take the page away for a moment.
    setTimeout(() => emitShortcut(id), 0);
    return "done";
  },
};

/** Run one of them. `app:` is App's, which owns the app column. */
export function runOwnCommand(id: string): boolean {
  const [, kind, rest] = /^(model|space|run|start|theme):(.*)$/s.exec(id) ?? [];
  if (!kind) return false;
  if (kind === "model") {
    const at = rest.indexOf(":");
    if (at > 0) void eaConfigSet({ agent: rest.slice(0, at), model: rest.slice(at + 1) }).catch(() => {});
  } else if (kind === "theme") {
    if (allThemes().some((t) => t.id === rest)) setActiveTheme(rest);
  } else {
    setMode("workspace");
    if (kind === "space") window.dispatchEvent(new CustomEvent("even:browser-show-space", { detail: rest }));
    else {
      const setup = kind === "start" ? findStart(rest) : CODING_AGENTS.some((a) => a.id === rest) ? lastSetup(rest, project()) : undefined;
      if (setup) requestStart({ setup });
    }
  }
  return true;
}
