// The user's assistant on the phone pager and in Telegram: ONE conversation.
//
// The phone's assistant chat (install id "ea") and Telegram's messages to the
// assistant are not separate agent chats. They mirror Nova's own thread (the
// same store the desktop Assistant view shows), so history carries across
// desktop, phone and Telegram, and nothing opens in the Even Agents panel.
//
// - Phone: the whole recent thread is pushed to the phone's chat (it replaces
//   its view on every push), with Nova's approval cards inline. The phone can
//   look at a side chat instead, start one or delete one: each phone has its
//   own open chat, and picking one there never moves the desktop.
// - Telegram: Nova's replies since the latest Telegram message stream into the
//   "tg-ea" mirror, which edits its Telegram messages in place as they grow.
//
// Messages typed on either surface go into Nova's thread; while Nova is
// working they steer the running task like a desktop follow-up.

import { agentLabel } from "@/lib/codingAgents";
import { useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { partsText, splitAttachments, type ChatMessage, type ChatToolCall, type MessagePart } from "@/lib/agentChat";
import {
  getSnapshot,
  isStreaming,
  mergeThreads,
  onThreadsChange,
  peekThread,
  readElsewhere,
  subscribe,
  subscribeInstall,
  subscribeThreads,
  threadBgTasks,
  threadGone,
  threadReady,
  threadUnread,
} from "@/lib/agentChatStore";
import { listThreads, type ThreadInfo } from "@/lib/agentThreads";
import { MAIN_CHAT, NEW_CHAT, chatTitle, chatsByDay, deleteChat, isSideChat } from "@/lib/eaChats";
import type { BgTask } from "@/lib/agentPackages";
import {
  VIA_RE,
  assistantBlocks,
  composerNote,
  liveActivity,
  groupRoutines,
  systemLine,
  type LiveRuns,
  type RoutineRun,
  type SystemLine,
} from "@/lib/assistantDisplay";
import { targetSummary } from "@/lib/eaRuns";
import { isRoutineThread } from "@/lib/eaRoutineRuns";
import { eaJobsList, jobsAsBgTasks, type EaJob } from "@/lib/eaJobs";
import {
  EA_ID,
  describeSchedule,
  eaName,
  eaPronoun,
  eaRemoteCommand,
  eaMissions,
  eaRoutines,
  eaTasks,
  sendToEa,
  type EaConfig,
  type Mission,
  type Routine,
  type Tasks,
} from "@/lib/ea";
import type { Gate } from "@/lib/gates";
import { chatGate, type ChatGate } from "@/lib/pagerGate";
import { redactMessages, redactSecrets, redactValue } from "@/lib/redact";
import { messageFiles, type SentFile } from "@/lib/sentFiles";
import { stepText } from "@/lib/toolStep";
import { workTitle } from "@/lib/workSentence";
import { phoneSavedIds, shrinkStageForPhone, stageItemInMessage } from "@/lib/pagerStage";
import {
  removeStageBookmark,
  saveStageBookmark,
  stageBookmarksNow,
  subscribeStageBookmarks,
} from "@/lib/stageApi";

/** Telegram's mirror of the assistant (src-tauri/src/telegram.rs EA_CHAT_ID). */
export const TG_EA_CHAT = "tg-ea";
const PHONE_KEY = "even.ea.phoneChats";
/** How much of the thread the phone gets: enough history to scroll back. */
const PHONE_WINDOW = 80;
/** Which chat each phone has open ({chatId: thread}; absent: the main one). */
const PHONE_OPEN_KEY = "even.ea.phoneOpen";
/** Side chats a phone lists; older ones are on the desktop. */
const PHONE_CHATS = 40;

/** A chat of the assistant's that a phone may open, else null. The phone makes
 *  the key of a new chat itself, so it can be typed in at once. */
export function phoneThread(key: unknown): string | null {
  if (key === EA_ID) return EA_ID;
  return typeof key === "string" && isSideChat(key) && /^ea--[a-z0-9]{4,40}$/i.test(key) ? key : null;
}

export type PhoneChat = { key: string; title: string; day?: string; state?: "working" | "new" };

/** The assistant's chats as a phone lists them: the main one, then the side
 *  chats by day. No times in it: they would change with every frame. */
export function phoneChats(threads: ThreadInfo[], stateOf: (key: string) => PhoneChat["state"], now = Date.now()): PhoneChat[] {
  const row = (key: string, title: string, day?: string): PhoneChat => {
    const state = stateOf(key);
    return { key, title: title.slice(0, 80), ...(day ? { day } : {}), ...(state ? { state } : {}) };
  };
  return [
    row(EA_ID, MAIN_CHAT),
    ...chatsByDay(threads.filter((t) => t.messages > 0), "", now)
      .flatMap((d) => d.chats.map((t) => row(t.key, chatTitle(t), d.label)))
      .slice(0, PHONE_CHATS),
  ];
}

function loadPhoneOpen(): Record<string, string> {
  try {
    const v = JSON.parse(localStorage.getItem(PHONE_OPEN_KEY) || "{}") as Record<string, unknown>;
    return Object.fromEntries(Object.entries(v ?? {}).flatMap(([k, t]) => (phoneThread(t) ? [[k, t as string]] : [])));
  } catch {
    return {};
  }
}
function savePhoneOpen(v: Record<string, string>) {
  try {
    localStorage.setItem(PHONE_OPEN_KEY, JSON.stringify(v));
  } catch {
    /* best effort */
  }
}

function loadPhoneChats(): Set<string> {
  try {
    const v = JSON.parse(localStorage.getItem(PHONE_KEY) || "[]");
    return new Set(Array.isArray(v) ? v.filter((x) => typeof x === "string") : []);
  } catch {
    return new Set();
  }
}
function savePhoneChats(s: Set<string>) {
  try {
    localStorage.setItem(PHONE_KEY, JSON.stringify([...s]));
  } catch {
    /* best effort */
  }
}

/** Background routine runs' live threads, as the desktop reads them. */
const liveRuns: LiveRuns = (key) => {
  const s = peekThread(key);
  return s ? { messages: s.messages, streaming: s.streaming } : undefined;
};

const textOf = (m: ChatMessage) => (m.role === "user" ? partsText(m.parts) : "");

/** A tool call as the phone gets it: the group it belongs to and that
 *  group's plain-words summary (the desktop Assistant's), or hidden. */
export type PhonePart =
  | Extract<MessagePart, { type: "text" }>
  | (Extract<MessagePart, { type: "tool" }> & {
      group?: number;
      summary?: string;
      failed?: boolean;
      running?: boolean;
      hidden?: boolean;
      /** The call in plain words, a step of the group's activity row. */
      step?: string;
    });

/** A message as the phone's assistant chat renders it, already laid out the
 *  way the desktop Assistant view does (src/lib/assistantDisplay.ts). */
export type PhoneMessage = Omit<ChatMessage, "parts"> & {
  parts: PhonePart[];
  /** A user-side message shown as a quiet system line (routine run, agent update). */
  line?: SystemLine;
  /** A routine trigger, shown as one collapsed row (the replies that answer it
   *  carry `inRoutine` with this message's id and render inside it). */
  routine?: {
    name: string;
    ts?: number;
    summary: string;
    needsYou: boolean;
    running: boolean;
    replies: number;
    /** Waiting for another routine run to finish. */
    queued?: boolean;
    /** The run record's id (background runs). */
    runId?: string;
  };
  inRoutine?: string;
  /** Which surface a user message came from ("telegram", "phone"). */
  via?: string;
  /** Files sent with a user message (names only; the paths stay on the desktop). */
  files?: string[];
  /** Files the assistant sent with this reply (ea_attach / ea_notify). The
   *  phone fetches each on demand, sealed, by id (pager.rs file_get). */
  attachments?: SentFile[];
  /** The reply still running, and what its spinner says. */
  live?: boolean;
  activity?: string;
};

const fileName = (p: string) => p.split(/[/\\]/).filter(Boolean).pop() ?? p;

/** The thread as the phone shows it: recent window, channel markers removed,
 *  tool calls grouped and summarised and system lines marked exactly as the
 *  desktop Assistant shows them. `streaming`: the newest reply is running.
 *  `live`: background routine runs' own threads, as on the desktop. A
 *  background run's replies come from its run (live, or the transcript its
 *  marker kept) and follow its row, tagged `inRoutine`; what the main
 *  conversation says meanwhile stays outside it. */
export function phoneView(messages: ChatMessage[], streaming = false, live?: LiveRuns): PhoneMessage[] {
  const lastAssistantId = [...messages].reverse().find((x) => x.role === "assistant" && !x.notice)?.id;
  // Routine runs fold into one row; worked out over the whole thread so a
  // (legacy) run that starts before the window still groups its replies.
  const runOf = new Map<string, RoutineRun>();
  const memberOf = new Map<string, string>();
  for (const it of groupRoutines(messages, streaming, live)) {
    if (it.kind !== "routine") continue;
    runOf.set(it.run.id, it.run);
    if (!it.run.ref) for (const r of it.run.replies) memberOf.set(r.id, it.run.id);
  }
  const out: PhoneMessage[] = [];
  for (const m of messages.slice(-PHONE_WINDOW)) {
    const v = phoneMessage(m, streaming && m.id === lastAssistantId);
    const run = runOf.get(m.id);
    if (run) {
      const { name, ts, needsYou, running, queued } = run;
      // The summary is reply text outside `parts`, so redaction would miss it.
      const summary = redactSecrets(run.summary);
      out.push({
        ...v,
        routine: {
          name,
          ...(ts ? { ts } : {}),
          summary,
          needsYou,
          running,
          replies: run.replies.length,
          ...(queued ? { queued: true } : {}),
          ...(run.ref?.runId ? { runId: run.ref.runId } : {}),
        },
      });
      if (run.ref) {
        const lastReply = [...run.replies].reverse().find((r) => !r.notice)?.id;
        for (const r of run.replies) out.push({ ...phoneMessage(r, !!run.streaming && r.id === lastReply), inRoutine: m.id });
      }
      continue;
    }
    const inRoutine = memberOf.get(m.id);
    out.push(inRoutine ? { ...v, inRoutine } : v);
  }
  return out;

  function phoneMessage(m: ChatMessage, live: boolean): PhoneMessage {
    if (m.role === "user") {
      const line = systemLine(m);
      if (line) return { ...m, line };
      const raw = textOf(m);
      const via = VIA_RE.exec(raw);
      const { text, paths } = splitAttachments(raw.replace(VIA_RE, ""));
      if (!via && !paths.length) return m;
      return {
        ...m,
        parts: [{ type: "text", text }],
        ...(via ? { via: via[1] } : {}),
        ...(paths.length ? { files: paths.map(fileName) } : {}),
      };
    }
    if (m.notice) return m;
    const blocks = assistantBlocks(m);
    const groupOf = new Map<ChatToolCall, { group: number; summary: string; failed: boolean; running: boolean }>();
    blocks.forEach((b, bi) => {
      if (b.kind !== "tools") return;
      const g = {
        group: b.i,
        // File names come from the calls, so a secret in one is masked here.
        summary: redactSecrets(workTitle(b.tools)),
        failed: b.tools.some((t) => !!t.errorText),
        running: live && bi === blocks.length - 1,
      };
      for (const t of b.tools) groupOf.set(t, g);
    });
    const parts: PhonePart[] = m.parts.map((p) =>
      p.type === "text"
        ? { ...p, text: shrinkStageForPhone(p.text) }
        : p.type !== "tool"
          ? p
          : { ...p, ...(groupOf.has(p.tool) ? { ...groupOf.get(p.tool)!, step: redactSecrets(stepText(p.tool)) } : { hidden: true }) },
    );
    const attachments = messageFiles(m);
    return {
      ...m,
      parts,
      ...(live ? { live: true, activity: liveActivity(m) } : {}),
      ...(attachments.length ? { attachments } : {}),
    };
  }
}

/** What the phone shows around the assistant's thread, like the desktop
 *  Assistant view: the cards above the composer (work handed to agents,
 *  background tasks), the line under it, and the routines and missions
 *  drawers. */
export type PhoneExtras = {
  /** Ids of the stage items the user bookmarked: the phone fills the save
   *  icon on those cards and saves or removes through stage_save/remove. */
  stageSaved?: string[];
  /** The assistant's chats, and the one this phone has open. */
  chats?: { open: string; title: string; list: PhoneChat[] };
  bgTasks: BgTask[];
  tasks: { running: { runId: string; paneId: string; task: string }[]; finished: { runId: string; task: string }[] };
  note: string;
  routines: {
    id: string;
    name: string;
    task: string;
    schedule: string;
    enabled: boolean;
    nextRunMs: number;
    lastResult: string;
    mission: boolean;
    /** Checklist items (count), and how many the last run ticked. */
    checklist?: { items: number; done: number };
  }[];
  /** The assistant's missions, open ones first (read-only on the phone). */
  missions: {
    id: string;
    title: string;
    status: Mission["status"];
    goal: string;
    lastLog: string;
    lastLogMs: number;
    /** One line per measurable target: "Signups: 120 of 500 users (24%), due Jan 31 · 53 days left". */
    targets?: string[];
  }[];
};

const MISSION_ORDER: Record<Mission["status"], number> = { blocked: 0, active: 1, planning: 2, paused: 3, done: 4 };

export function phoneExtras(input: {
  cfg: EaConfig | null;
  queued: number;
  bgTasks: BgTask[];
  tasks: Tasks;
  routines: Routine[];
  missions?: Mission[];
  saved?: readonly { id: string }[];
  chats?: PhoneExtras["chats"];
}): PhoneExtras {
  const routines = [...input.routines]
    .sort((a, b) => Number(b.enabled) - Number(a.enabled) || (a.nextRunMs || Infinity) - (b.nextRunMs || Infinity))
    .slice(0, 30)
    .map((r) => ({
      id: r.id,
      name: r.name,
      task: r.task.slice(0, 300),
      schedule: describeSchedule(r.schedule),
      enabled: r.enabled,
      nextRunMs: r.nextRunMs,
      lastResult: (r.lastResult || "").slice(0, 300),
      mission: !!r.mission,
      ...(r.checklist?.length
        ? { checklist: { items: r.checklist.length, done: r.checklist.filter((c) => c.done).length } }
        : {}),
    }));
  // Open missions first (the desktop drawer's order), the newest done ones
  // last; short, so the frame stays small.
  const missions = [...(input.missions ?? [])]
    .sort((a, b) => (MISSION_ORDER[a.status] ?? 5) - (MISSION_ORDER[b.status] ?? 5) || b.updatedMs - a.updatedMs)
    .slice(0, 20)
    .map((m) => {
      const last = m.log.length ? m.log[m.log.length - 1] : null;
      return {
        id: m.id,
        title: m.title.slice(0, 120),
        status: m.status,
        goal: m.goal.slice(0, 200),
        lastLog: (last?.text || "").slice(0, 200),
        lastLogMs: last?.ts || 0,
        ...(m.targets?.length ? { targets: m.targets.slice(0, 6).map((t) => targetSummary(t).slice(0, 160)) } : {}),
      };
    });
  const extras: PhoneExtras = {
    ...(input.saved ? { stageSaved: phoneSavedIds(input.saved) } : {}),
    ...(input.chats ? { chats: input.chats } : {}),
    bgTasks: input.bgTasks.map((t) => ({ id: t.id, kind: t.kind, description: t.description, started_ms: t.started_ms })),
    tasks: {
      running: input.tasks.running.map((t) => ({ runId: t.runId, paneId: t.paneId, task: t.task.slice(0, 200) })),
      // The desktop shows the three newest; dismissing them stays a desktop action.
      finished: input.tasks.finished.slice(0, 3).map((t) => ({ runId: t.runId, task: t.task.slice(0, 200) })),
    },
    note: composerNote(eaName(input.cfg), eaPronoun(input.cfg), input.queued),
    routines,
    missions,
  };
  // Remote surface: mask credentials, like the messages.
  return redactValue(extras) as PhoneExtras;
}

/** Nova's replies to the latest Telegram message (Telegram already shows what
 *  the user typed). Ends at the next message typed somewhere else, so a later
 *  desktop conversation is not posted to Telegram. */
export function telegramView(messages: ChatMessage[]): ChatMessage[] | null {
  let start = -1;
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i].role === "user" && textOf(messages[i]).startsWith("[via telegram]")) {
      start = i;
      break;
    }
  }
  if (start === -1) return null;
  const out: ChatMessage[] = [];
  for (const m of messages.slice(start + 1)) {
    if (m.role === "user") {
      // A routine run that started meanwhile works in the background: the
      // reply to Telegram goes on past its marker.
      if (m.routineRun || textOf(m).startsWith("[via telegram]")) continue;
      break;
    }
    out.push(m);
  }
  return out;
}

export function useEaRemote() {
  useEffect(() => {
    const phones = loadPhoneChats();
    const opened = loadPhoneOpen();
    let threads: ThreadInfo[] = [];
    let name = "Assistant";
    let gates: ChatGate[] = [];
    let telegramLive = false;
    // The assistant's config (its name and pronoun for the composer note), the
    // work it handed to agents, and its routines: the phone shows them the way
    // the desktop Assistant view does.
    let cfg: EaConfig | null = null;
    let tasks: Tasks = { running: [], finished: [] };
    let routines: Routine[] = [];
    let jobs: EaJob[] = [];
    let missions: Mission[] = [];
    // Answers to /model and /agent typed on the phone: shown at the end of the
    // phone's thread until the conversation moves on (they are not messages to
    // the assistant, so they are not in its thread).
    let notes: { thread: string; at: number; msg: ChatMessage }[] = [];
    const last: Record<string, number> = {};
    const timers: Record<string, ReturnType<typeof setTimeout> | null> = {};

    /** The chat a phone has open (the main one once its own was deleted). */
    const openOn = (chatId: string) => {
      const key = opened[chatId];
      return key && !threadGone(key) ? key : EA_ID;
    };
    const openChat = (chatId: string, key: string) => {
      const before = openOn(chatId);
      if (key === EA_ID) delete opened[chatId];
      else opened[chatId] = key;
      savePhoneOpen(opened);
      // Both were on that screen: nothing in them is new any more.
      readElsewhere(before);
      readElsewhere(key);
    };
    const stateOf = (key: string): PhoneChat["state"] => {
      const s = peekThread(key);
      // The main chat's background work has its own list on the phone.
      const working = key === EA_ID ? !!s?.streaming : isStreaming(key) || threadBgTasks(key).length > 0;
      return working ? "working" : threadUnread(key) ? "new" : undefined;
    };

    const pushNow = (chatId: string) => {
      last[chatId] = Date.now();
      if (chatId !== TG_EA_CHAT && openOn(chatId) !== EA_ID) return pushPhone(chatId, openOn(chatId));
      const msgs = getSnapshot(EA_ID).messages;
      // The main conversation only: a routine run working in its own thread
      // does not make the assistant "thinking".
      const status = getSnapshot(EA_ID).streaming ? "thinking" : "idle";
      if (chatId === TG_EA_CHAT) {
        const view = telegramView(msgs);
        if (!view) return;
        void invoke("pager_push_chat", {
          chatId,
          messagesJson: JSON.stringify(redactMessages(view)),
          title: name,
          status,
          gatesJson: "[]",
        }).catch(() => {});
        return;
      }
      pushPhone(chatId, EA_ID);
    };
    const pushPhone = (chatId: string, thread: string) => {
      // Still being read from disk: its own change pushes it.
      if (thread !== EA_ID && !threadReady(thread)) return;
      const snap = getSnapshot(thread);
      const msgs = snap.messages;
      const status = snap.streaming ? "thinking" : "idle";
      notes = notes.filter((n) => n.thread !== thread || n.at === msgs.length);
      const list = phoneChats(mergeThreads(EA_ID, threads), (key) => (key === thread ? (stateOf(key) === "working" ? "working" : undefined) : stateOf(key)));
      void invoke("pager_push_chat", {
        chatId,
        messagesJson: JSON.stringify(
          redactMessages([...phoneView(msgs, status === "thinking", liveRuns), ...notes.filter((n) => n.thread === thread).map((n) => n.msg as PhoneMessage)]),
        ),
        title: name,
        status,
        gatesJson: JSON.stringify(gates),
        extrasJson: JSON.stringify(
          phoneExtras({
            cfg,
            queued: snap.queue.length,
            // Detached agent jobs ride along in the phone's background list.
            bgTasks: [...snap.bgTasks, ...jobsAsBgTasks(jobs)],
            tasks,
            routines,
            missions,
            saved: stageBookmarksNow(),
            chats: { open: thread, title: list.find((c) => c.key === thread)?.title ?? NEW_CHAT, list },
          }),
        ),
      }).catch(() => {});
    };
    // ~7 pushes a second while streaming, always delivering the final state.
    const push = (chatId: string) => {
      const gap = Date.now() - (last[chatId] || 0);
      if (gap >= 150) pushNow(chatId);
      else if (!timers[chatId])
        timers[chatId] = setTimeout(() => {
          timers[chatId] = null;
          pushNow(chatId);
        }, 150 - gap);
    };
    const pushAll = () => {
      for (const id of phones) if (openOn(id) === EA_ID) push(id);
      if (telegramLive) push(TG_EA_CHAT);
    };

    const unsub = subscribeInstall(EA_ID, pushAll);
    const unsubSide = subscribeThreads(isSideChat, () => {
      for (const id of phones) if (openOn(id) !== EA_ID) push(id);
    });
    // The list of chats: read again when one is added, named, deleted, or
    // starts or ends a reply.
    let listTimer: ReturnType<typeof setTimeout> | null = null;
    const loadThreads = () => {
      if (!phones.size || listTimer) return;
      listTimer = setTimeout(() => {
        listTimer = null;
        void listThreads(EA_ID)
          .then((l) => {
            threads = Array.isArray(l) ? l : threads;
            for (const id of phones) push(id);
          })
          .catch(() => {});
      }, 200);
    };
    const unsubList = [subscribe(loadThreads), onThreadsChange(loadThreads)];
    loadThreads();
    // Routine runs work in their own threads: their rows on the phone follow them.
    const unsubRuns = subscribeThreads(isRoutineThread, () => {
      for (const id of phones) push(id);
    });
    // Bookmarks change from the desktop stage or from a phone: both refresh
    // the save icons on every attached phone.
    const unsubSaved = subscribeStageBookmarks(() => {
      for (const id of phones) push(id);
    });
    const uns: Promise<() => void>[] = [];
    // The title carries the agent and model ("Nova · Codex · gpt-6.2-sol"):
    // the phone shows the name as the header and the rest on its model chip.
    type Cfg = { name?: string; agent?: string; model?: string };
    const titleOf = (c: Cfg | null) => {
      const n = c?.name?.trim() ? c.name.trim() : "Assistant";
      const a = c?.agent ? agentLabel(c.agent) : "";
      return [n, a, a ? c?.model || "Auto" : ""].filter(Boolean).join(" · ");
    };
    void invoke<Cfg>("ea_config_get")
      .then((c) => {
        name = titleOf(c);
        cfg = c as EaConfig | null;
      })
      .catch(() => {});
    uns.push(
      listen<Cfg>("ea-config", (e) => {
        name = titleOf(e.payload);
        cfg = e.payload as EaConfig;
        for (const id of phones) pushNow(id);
      }),
    );

    // The cards and the routines and missions drawers: loaded once, on every change, and
    // every 30 s (what the desktop's live lists do), pushed only when a phone
    // is attached (the pager drops unchanged frames).
    const loadTasks = () =>
      void eaTasks()
        .then((t) => {
          tasks = t ?? tasks;
          for (const id of phones) push(id);
        })
        .catch(() => {});
    const loadRoutines = () =>
      void eaRoutines()
        .then((r) => {
          routines = Array.isArray(r) ? r : routines;
          for (const id of phones) push(id);
        })
        .catch(() => {});
    const loadMissions = () =>
      void eaMissions()
        .then((m) => {
          missions = Array.isArray(m) ? m : missions;
          for (const id of phones) push(id);
        })
        .catch(() => {});
    const loadJobs = () =>
      void eaJobsList()
        .then((j) => {
          jobs = Array.isArray(j) ? j : jobs;
          for (const id of phones) push(id);
        })
        .catch(() => {});
    loadTasks();
    loadRoutines();
    loadMissions();
    loadJobs();
    uns.push(listen("ea-jobs-changed", loadJobs));
    uns.push(listen("ea-tasks-changed", loadTasks));
    uns.push(listen("ea-routines-changed", loadRoutines));
    uns.push(listen("ea-missions-changed", loadMissions));
    const poll = setInterval(() => {
      if (!phones.size) return;
      loadTasks();
      loadRoutines();
      loadMissions();
      loadJobs();
    }, 30000);

    // A message from Telegram to the assistant: start mirroring the reply.
    uns.push(
      listen<{ channel: string }>("ea-remote", (e) => {
        if (e.payload.channel === "telegram") telegramLive = true;
      }),
    );

    uns.push(
      listen<{
        action: string;
        chatId?: string;
        installId?: string | null;
        text?: string;
        messageId?: string;
        stageId?: string;
        thread?: string | null;
      }>("pager-chat", (ev) => {
        const p = ev.payload;
        if (p.action === "open" && p.installId === EA_ID && p.chatId) {
          phones.add(p.chatId);
          savePhoneChats(phones);
          const key = phoneThread(p.thread);
          if (key && !threadGone(key)) openChat(p.chatId, key);
          loadThreads();
          pushNow(p.chatId);
        } else if (p.action === "chat_delete" && p.chatId && phones.has(p.chatId)) {
          const key = phoneThread(p.thread);
          if (!key || key === EA_ID) return;
          deleteChat(key);
          for (const id of phones) pushNow(id);
        } else if (p.action === "send" && p.chatId && phones.has(p.chatId)) {
          const text = (p.text || "").trim();
          if (!text) return;
          const chatId = p.chatId;
          // The chat it was typed in, even if this phone has moved on since.
          const named = phoneThread(p.thread);
          const thread = named && !threadGone(named) ? named : openOn(chatId);
          void eaRemoteCommand(text).then((reply) => {
            if (reply === null) {
              sendToEa(`[via phone] ${text}`, "phone", undefined, undefined, thread);
              return;
            }
            const at = getSnapshot(thread).messages.length;
            const id = `note-${Date.now()}`;
            notes.push(
              { thread, at, msg: { id: `${id}-q`, role: "user", parts: [{ type: "text", text }] } },
              { thread, at, msg: { id, role: "assistant", parts: [{ type: "text", text: reply }] } },
            );
            pushNow(chatId);
          });
        } else if (p.action === "close" && p.chatId && phones.delete(p.chatId)) {
          savePhoneChats(phones);
          delete opened[p.chatId];
          savePhoneOpen(opened);
        } else if (p.action === "sync") {
          for (const id of phones) pushNow(id);
        } else if (p.action === "stage_save" && p.chatId && phones.has(p.chatId) && p.messageId && p.stageId) {
          // The item comes from the desktop's own copy of the thread, never
          // from the phone. A save that finds nothing re-pushes the real state
          // so the phone's optimistic icon settles back.
          const chatId = p.chatId;
          // Routine runs' replies too (they live with their run, not in the thread).
          const all = getSnapshot(openOn(chatId)).messages.flatMap((m) =>
            m.routineRun ? [m, ...(m.routineRun.replies ?? liveRuns(m.routineRun.thread)?.messages ?? [])] : [m],
          );
          const item = stageItemInMessage(all, p.messageId, p.stageId);
          if (!item) pushNow(chatId);
          else void saveStageBookmark(item).catch(() => pushNow(chatId));
        } else if (p.action === "stage_remove" && p.chatId && phones.has(p.chatId) && p.stageId) {
          const chatId = p.chatId;
          void removeStageBookmark(p.stageId).catch(() => pushNow(chatId));
        }
      }),
    );

    // Nova's approval cards, shown inline in the phone's assistant chat.
    uns.push(
      listen<Gate>("even-gate", (e) => {
        const g = e.payload;
        if (g.runId !== `chat:${EA_ID}`) return;
        gates = [
          ...gates.filter((x) => x.gate_id !== g.gateId),
          chatGate(g),
        ];
        for (const id of phones) pushNow(id);
      }),
    );
    uns.push(
      listen<{ gateId: string }>("even-gate-resolved", (e) => {
        if (!gates.some((g) => g.gate_id === e.payload.gateId)) return;
        gates = gates.filter((g) => g.gate_id !== e.payload.gateId);
        for (const id of phones) pushNow(id);
      }),
    );

    return () => {
      clearInterval(poll);
      unsub();
      unsubRuns();
      unsubSaved();
      unsubSide();
      unsubList.forEach((f) => f());
      if (listTimer) clearTimeout(listTimer);
      uns.forEach((u) => void u.then((f) => f()));
      Object.values(timers).forEach((t) => t && clearTimeout(t));
    };
  }, []);
}
