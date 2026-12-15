// The assistant's always-on wiring, mounted once at the app root regardless of
// which view is showing: routines run in the background, Telegram messages reach the
// assistant and get their answers back, the assistant can switch the view and
// set up companies (Space + pinned folder). Cmd/Ctrl+Shift+J is in App's
// shortcut table (toggle-assistant).

import { startTransition, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { nextId } from "@/lib/agentChat";
import { isRoutineMarker, type LiveRuns } from "@/lib/assistantDisplay";
import {
  appendMessage,
  discardThread,
  getSnapshot,
  interruptedChecked,
  markUnread,
  peekThread,
  postNotice,
  stopThread,
  subscribe,
  subscribeThreads,
  threadExists,
  threadKey,
  threadReady,
  updateMessage,
} from "@/lib/agentChatStore";
import { IS_ASSISTANT_WINDOW } from "@/lib/assistantWindow";
import { callMain } from "@/lib/chatMirror";
import { listThreads } from "@/lib/agentThreads";
import {
  fallbackThreadId,
  isRoutineThread,
  recordIds,
  routineThreadKey,
  runOutcome,
  startable,
  threadIdle,
  type Marker,
  type Outcome,
} from "@/lib/eaRoutineRuns";
import { startSideChats } from "@/lib/eaChats";
import { tidyTakeNote } from "@/lib/memory";
import { EA_ID, eaCompanies, eaRemoteCommand, eaRoutineResult, openCompany, sendRoutineRun, sendToEa, setMode, type Company } from "@/lib/ea";
import { ensureSpace } from "@/lib/workspaces";

// ---- routine runs, in the background ----
//
// A fire adds a marker to the assistant's thread and starts the run in its
// own thread (eaRoutineRuns.ts says why). The main conversation is never
// queued behind it and nothing it says is folded into it. When the run's
// thread goes idle, the run is over: its transcript is copied into the
// marker, the run record and the routine get its result, and its thread is
// closed. Runs this session knows, by marker id; the marker in the thread
// mirrors each (a cleared chat loses the marker, not the run).
const runs = new Map<string, Marker>();
/** Runs the user stopped. */
const stopping = new Set<string>();
/** Runs that were working when Even last quit. */
const inherited = new Set<string>();
const idleSince = new Map<string, number>();
const hadBg = new Set<string>();
let loaded = false;
let checkTimer: ReturnType<typeof setTimeout> | undefined;
let checkAt = 0;

function setRun(id: string, patch: Partial<Marker["routineRun"]>) {
  const m = runs.get(id);
  if (!m) return;
  const next: Marker = { ...m, routineRun: { ...m.routineRun, ...patch } };
  runs.set(id, next);
  updateMessage(EA_ID, id, (x) => ({ ...x, routineRun: next.routineRun }));
}

function scheduleCheck(ms = 0) {
  const at = Date.now() + ms;
  if (checkTimer !== undefined && checkAt <= at) return;
  if (checkTimer !== undefined) clearTimeout(checkTimer);
  checkAt = at;
  checkTimer = setTimeout(() => {
    checkTimer = undefined;
    check();
  }, ms);
}

/** Start what may start, under the cap. */
function pump() {
  if (!loaded) return;
  for (const m of startable([...runs.values()])) {
    setRun(m.id, { state: "running", startedMs: Date.now() });
    sendRoutineRun(m.routineRun.thread, m.routineRun.prompt, m.routineRun.routineId);
  }
}

/** End the runs whose thread went idle; start the next ones. */
function check() {
  if (!loaded) return;
  const now = Date.now();
  for (const m of [...runs.values()]) {
    const r = m.routineRun;
    if (r.state !== "running") continue;
    const t = getSnapshot(r.thread);
    if (t.bgTasks.length) hadBg.add(m.id);
    const idle = threadIdle({ ready: threadReady(r.thread), streaming: t.streaming, queue: t.queue.length, bgTasks: t.bgTasks.length });
    if (!idle) {
      idleSince.delete(m.id);
      continue;
    }
    const since = idleSince.get(m.id) ?? now;
    idleSince.set(m.id, since);
    // A background task that just ended is followed by the CLI's report on
    // it: give that a moment to start before the run counts as over.
    const grace = stopping.has(m.id) || inherited.has(m.id) ? 0 : hadBg.has(m.id) ? 6000 : 1500;
    if (now - since < grace) {
      scheduleCheck(grace - (now - since));
      continue;
    }
    finish(m, runOutcome(t.messages, { stopped: stopping.has(m.id), inherited: inherited.has(m.id) }));
  }
  pump();
}

function finish(m: Marker, o: Outcome) {
  const r = m.routineRun;
  setRun(m.id, { state: o.state, endedMs: Date.now(), summary: o.summary, needsYou: o.needsYou, replies: o.replies });
  runs.delete(m.id);
  for (const s of [stopping, inherited, hadBg]) s.delete(m.id);
  idleSince.delete(m.id);
  void eaRoutineResult(
    r.routineId,
    o.summary,
    r.runId ? { runId: r.runId, status: o.status, error: o.error, messageIds: recordIds(m, o.replies) } : undefined,
  ).catch(() => {});
  discardThread(r.thread);
  // It asked for the user: the Assistant shows as unread until they look.
  if (o.needsYou) markUnread(EA_ID);
}

type Fire = { id: string; name: string; task: string; prompt?: string; runId?: string; thread?: string };

function onFire(p: Fire) {
  const runId = p.runId || "";
  if (runId && [...runs.values()].some((m) => m.routineRun.runId === runId)) return;
  // `prompt` carries the checklist and mission targets; older backends send only the task.
  const prompt = p.prompt || `[Routine: ${p.name}] ${p.task}`;
  const marker: Marker = {
    id: nextId(),
    role: "user",
    ts: Date.now(),
    parts: [{ type: "text", text: prompt }],
    routineRun: {
      runId,
      routineId: p.id,
      name: p.name,
      thread: routineThreadKey(p.thread || fallbackThreadId(runId)),
      state: "queued",
      prompt,
    },
  };
  runs.set(marker.id, marker);
  appendMessage(EA_ID, marker);
  pump();
}

/** Stop a routine run (its row's stop button). A queued one never starts. */
export function stopRoutineRun(markerId: string) {
  // The runs live in the main window.
  if (IS_ASSISTANT_WINDOW) return callMain("stopRoutine", markerId);
  const m = runs.get(markerId);
  if (!m) return;
  if (m.routineRun.state === "queued") {
    const summary = "Stopped before it started.";
    finish(m, { state: "cancelled", status: "cancelled", summary, error: summary, needsYou: false, replies: [] });
    pump();
    return;
  }
  stopping.add(markerId);
  stopThread(m.routineRun.thread);
  scheduleCheck(0);
}

/** After a launch: the runs the last quit interrupted. A running one is
 *  finished when its thread goes idle (picked up, or not); a queued one
 *  never started and its run was already closed. Threads of runs whose
 *  marker is gone (the chat was cleared) are closed. */
async function loadRuns() {
  await interruptedChecked();
  await new Promise<void>((resolve) => {
    const ok = () => threadReady(EA_ID);
    if (ok()) return resolve();
    const un = subscribe(() => {
      if (ok()) {
        un();
        resolve();
      }
    });
    // Also when the file read gives nothing to notify about.
    const t = setInterval(() => {
      if (ok()) {
        clearInterval(t);
        un();
        resolve();
      }
    }, 100);
  });
  for (const m of getSnapshot(EA_ID).messages) {
    if (!isRoutineMarker(m) || runs.has(m.id)) continue;
    const st = m.routineRun.state;
    if (st !== "running" && st !== "queued") continue;
    runs.set(m.id, m);
    if (st === "queued") {
      const summary = "Even closed before it started.";
      finish(m, { state: "cancelled", status: "cancelled", summary, error: summary, needsYou: false, replies: [] });
      continue;
    }
    inherited.add(m.id);
    getSnapshot(m.routineRun.thread);
  }
  const known = new Set([...runs.values()].map((m) => m.routineRun.thread));
  void listThreads(EA_ID)
    .then((list) => list.filter((t) => isRoutineThread(t.key) && !known.has(t.key)).forEach((t) => discardThread(t.key)))
    .catch(() => {});
  loaded = true;
  check();
}

/** Start routine runs: listen for fires and for their threads going idle.
 *  Returns the way to stop listening. (useEaRuntime calls this; so do tests.) */
export function startRoutineRuns(): () => void {
  const unsub = subscribe(() => scheduleCheck(0));
  const un = listen<Fire>("ea-routine", (e) => onFire(e.payload));
  void loadRuns();
  return () => {
    unsub();
    void un.then((f) => f());
  };
}

/** The live threads of background routine runs, for drawing their rows:
 *  re-renders whenever one of them changes. */
export function useRoutineLive(): LiveRuns {
  const [v, force] = useState(0);
  useEffect(() => subscribeThreads(isRoutineThread, () => startTransition(() => force((n) => n + 1))), []);
  return useMemo(() => {
    void v;
    return (key: string) => {
      const s = peekThread(key);
      return s ? { messages: s.messages, streaming: s.streaming } : undefined;
    };
  }, [v]);
}

export function useEaRuntime() {
  useEffect(() => startSideChats(), []);
  useEffect(() => {
    const unsub = startRoutineRuns();
    const uns: Promise<() => void>[] = [];

    uns.push(
      listen<{ text: string; channel: "telegram" | "phone" | "agent"; from?: string; paneId?: string }>("ea-remote", (e) => {
        if (e.payload.channel === "agent") {
          // Another agent asking: labelled as that agent (never as the user),
          // with the pane to answer in.
          const from = (e.payload.from || "an agent").replace(/[\]\n]/g, " ");
          const where = e.payload.paneId ? `, pane ${e.payload.paneId}` : "";
          sendToEa(`[via agent ${from}${where}] ${e.payload.text}`, "agent");
          return;
        }
        const ch = e.payload.channel === "phone" ? "phone" : "telegram";
        // /model and /agent switch what the assistant runs on; they are not
        // messages for it.
        void eaRemoteCommand(e.payload.text).then((reply) => {
          if (reply !== null) {
            if (ch === "telegram") void invoke("ea_remote_reply", { channel: "telegram", text: reply }).catch(() => {});
            return;
          }
          // The reply streams to Telegram through its assistant mirror
          // (useEaRemote), edited in place as it grows.
          sendToEa(`[via ${ch}] ${e.payload.text}`, ch);
        });
      }),
    );

    // Work Nova handed to a pane agent finished or went quiet.
    uns.push(
      listen<{ runId: string; paneId: string; task: string; note: string; state: string; thread?: string }>("ea-agent-update", (e) => {
        const p = e.payload;
        const what = p.state === "ended" ? "has finished (its pane closed)" : "went quiet, so it is probably done or waiting for input";
        const task = (p.task || "").replace(/[\]\n]/g, " ").slice(0, 80);
        const text = `[Agent update: ${task}] The agent in pane ${p.paneId} (run ${p.runId}) ${what}. Read it with even_terminal_read and decide the next step${p.note ? ` (your note: ${p.note})` : ""}.`;
        // Back to the chat that launched it. A routine's thread is over by
        // then, and a side chat may be deleted: the main one takes those.
        const from = p.thread ? threadKey(EA_ID, p.thread) : EA_ID;
        const own = from !== EA_ID && !isRoutineThread(from) ? threadExists(from) : Promise.resolve(false);
        void own.then((ok) => sendToEa(text, "routine", undefined, undefined, ok ? from : EA_ID));
      }),
    );

    uns.push(
      listen<{ mode: string; tabId?: string; company?: string }>("ea-mode", (e) => {
        setMode(e.payload.mode === "workspace" ? "workspace" : "assistant");
        const cid = e.payload.company;
        if (cid && e.payload.mode === "workspace")
          void eaCompanies().then((cs) => {
            const c = cs.find((x) => x.id === cid || x.name.toLowerCase() === cid.toLowerCase());
            if (c) openCompany(c);
          });
        const tab = e.payload.tabId;
        // Land on the tab the assistant wants to show, in its Space.
        if (tab && e.payload.mode === "workspace")
          window.setTimeout(() => window.dispatchEvent(new CustomEvent("even:browser-show-tab", { detail: tab })), 120);
      }),
    );

    uns.push(
      listen<Company>("ea-company-setup", (e) => {
        const c = e.payload;
        if (c.space) ensureSpace(c.space);
        if (c.folder) window.dispatchEvent(new CustomEvent("even:pin-folder", { detail: { path: c.folder, name: c.name } }));
      }),
    );


    // The overnight memory tidy: one line in the chat in the morning, once.
    const tidyNote = () =>
      void tidyTakeNote()
        .then((text) => {
          if (text) postNotice(EA_ID, text, { kind: "memory", status: "finished", description: "Memory tidy", summary: text });
        })
        .catch(() => {});
    tidyNote();
    const tidyTimer = window.setInterval(tidyNote, 10 * 60_000);
    window.addEventListener("focus", tidyNote);
    uns.push(listen("memory-tidied", tidyNote));

    // Showing a tab that lives in a company's Space selects that company's folder.
    const onSpaceShown = (e: Event) => {
      const name = String((e as CustomEvent<string>).detail || "").toLowerCase();
      if (!name) return;
      void eaCompanies().then((cs) => {
        const c = cs.find((x) => x.space.toLowerCase() === name);
        if (c?.folder) {
          window.dispatchEvent(new CustomEvent("even:pin-folder", { detail: { path: c.folder, name: c.name } }));
          window.dispatchEvent(new CustomEvent("even:select-folder", { detail: c.folder }));
        }
      });
    };
    window.addEventListener("even:space-shown", onSpaceShown);

    return () => {
      window.removeEventListener("even:space-shown", onSpaceShown);
      window.removeEventListener("focus", tidyNote);
      window.clearInterval(tidyTimer);
      unsub();
      uns.forEach((u) => void u.then((f) => f()));
    };
  }, []);
}
