import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import {
  applyStreamEvent,
  nextId,
  type ChatMessage,
} from "@/lib/agentChat";
import { redactMessages } from "@/lib/redact";
import type { Gate } from "@/lib/gates";
import {
  agentModels,
  agentWorkspace,
  chatStart,
  listPackages,
  type ChatStreamMsg,
} from "@/lib/agentPackages";

// Runs chats that a paired phone started (the Agent Pager). The FRONTEND owns the
// conversation — it drives the SAME `chatStart` + `even-agent-chat` reducers the
// desktop panel uses — and pushes each `ChatMessage[]` snapshot to the pager
// (`pager_push_chat`), which relays it to the phone. So the phone renders real
// chat, the desktop can mirror it (PagerMirrorView), and either side can send.
//
// A chat is either a SPECIALIST (real install id) or a GENERIC coding agent
// (synthetic install id `pager:<chatId>`, an agent type, a folder as cwd).

const AGENT_LABELS: Record<string, string> = { claude: "Claude", codex: "Codex", opencode: "OpenCode" };
const agentLabel = (a?: string) => (a ? AGENT_LABELS[a] ?? a : "Agent");
const baseName = (p?: string) => (p ? p.split(/[/\\]/).filter(Boolean).pop() ?? p : "");

// A chat's title names the agent running it, so the phone (which only gets the
// title with each frame) can show the current one in its agent picker:
// "Codex · my-repo" for a coding agent, "Gmail" or "Gmail · Codex" for a
// specialist on its default agent or a chosen one.
export function chatTitle(
  specialist: boolean,
  installId: string,
  agent: string | undefined,
  cwd: string | undefined,
  labels: Record<string, string>
): string {
  if (specialist) {
    const name = labels[installId] || "Agent";
    return agent ? `${name} · ${agentLabel(agent)}` : name;
  }
  return cwd ? `${agentLabel(agent)} · ${baseName(cwd)}` : agentLabel(agent);
}

export type PagerChat = {
  chatId: string;
  installId: string; // real (specialist) or synthetic (generic)
  agent?: string; // generic agent type; undefined lets a specialist resolve its own
  cwd?: string;
  title: string;
  specialist: boolean;
  messages: ChatMessage[];
  sending: boolean;
};

type OpenEvent = { action: "open"; chatId: string; installId?: string | null; agent?: string | null; folder?: string | null };
type SendEvent = { action: "send"; chatId: string; text: string };
type CloseEvent = { action: "close"; chatId: string };
type SyncEvent = { action: "sync" };
type PagerChatEvent = OpenEvent | SendEvent | CloseEvent | SyncEvent;

// A pending approval gate belonging to one pager chat, relayed inline in the
// chat's snapshot so the phone renders it inside the stream. The phone answers
// through the regular encrypted approval request (matched by gate_id).
type ChatGate = {
  gate_id: string;
  tool: string;
  command: string;
  description?: string;
  cwd?: string;
  kind?: string;
};

// Pager chat sessions: { [chatId]: { [agent]: sessionId } }.
const PAGER_SESSION_KEY = "even.pagerchat.sessions.v1";

function loadPagerSessions(): Record<string, Record<string, string>> {
  try {
    const raw = localStorage.getItem(PAGER_SESSION_KEY);
    const o = raw ? (JSON.parse(raw) as Record<string, Record<string, string>>) : {};
    return o && typeof o === "object" ? o : {};
  } catch {
    return {};
  }
}

function savePagerSessions(all: Record<string, Record<string, string>>) {
  try {
    localStorage.setItem(PAGER_SESSION_KEY, JSON.stringify(all));
  } catch {
    /* ignore */
  }
}

// Model chosen per chat from a remote surface: { [chatId]: modelId }. The
// desktop panel has a picker; the phone and Telegram had no way to say this at
// all, so every remote turn silently ran on the agent's default.
const PAGER_MODEL_KEY = "even.pagerchat.models.v1";

function loadPagerModels(): Record<string, string> {
  try {
    const raw = localStorage.getItem(PAGER_MODEL_KEY);
    const o = raw ? (JSON.parse(raw) as Record<string, string>) : {};
    return o && typeof o === "object" ? o : {};
  } catch {
    return {};
  }
}

function savePagerModels(all: Record<string, string>) {
  try {
    localStorage.setItem(PAGER_MODEL_KEY, JSON.stringify(all));
  } catch {
    /* ignore */
  }
}

export function usePagerChat() {
  const [chats, setChats] = useState<Record<string, PagerChat>>({});
  const [activeChatId, setActiveChatId] = useState<string | null>(null);
  // Refs so the (once-registered) event listener always sees the latest state
  // and helpers without re-subscribing.
  const chatsRef = useRef(chats);
  chatsRef.current = chats;
  // Session id per chat AND per coding agent: each CLI has its own session store,
  // so a chat can hold a resumable session in more than one. Kept in
  // localStorage, not just a ref, so a phone-started thread survives an Even
  // restart instead of resetting to a blank conversation.
  const sessionRefs = useRef<Record<string, Record<string, string>>>(loadPagerSessions());
  const resolvedAgentRefs = useRef<Record<string, string>>({});
  // Survives an Even restart for the same reason sessions do: a thread started
  // from the phone should come back on the model it was told to use.
  const modelRefs = useRef<Record<string, string>>(loadPagerModels());
  const labelsRef = useRef<Record<string, string>>({}); // installId -> display name

  // Cache installed specialist labels for chat titles.
  useEffect(() => {
    void listPackages()
      .then((recs) => {
        const map: Record<string, string> = {};
        for (const r of recs) map[r.install_id] = r.display_name || r.package_id;
        labelsRef.current = map;
      })
      .catch(() => {});
  }, []);

  const patchChat = useCallback((chatId: string, fn: (c: PagerChat) => PagerChat) => {
    setChats((prev) => (prev[chatId] ? { ...prev, [chatId]: fn(prev[chatId]) } : prev));
  }, []);

  // Push a chat's current snapshot to the pager (relayed to the phone). Rust
  // dedupes unchanged snapshots.
  const pushTimers = useRef<Record<string, ReturnType<typeof setTimeout> | null>>({});
  const pushLast = useRef<Record<string, number>>({});
  // Pending gates per chat, joined by run id ("chat:<installId>") so the phone
  // can show the approval inline where the agent stopped.
  const gatesRef = useRef<Record<string, ChatGate[]>>({});
  const pushNow = useCallback((chatId: string) => {
    const c = chatsRef.current[chatId];
    if (!c) return;
    pushLast.current[chatId] = Date.now();
    // Redact on the way OUT, not in state: the desktop panel keeps full
    // fidelity (you are at the trusted machine), while every remote surface —
    // the phone pager and Telegram, both fed by this snapshot — gets masked
    // credentials. One boundary, so a new surface cannot forget it.
    void invoke("pager_push_chat", {
      chatId,
      messagesJson: JSON.stringify(redactMessages(c.messages)),
      title: c.title,
      status: c.sending ? "thinking" : "idle",
      gatesJson: JSON.stringify(gatesRef.current[chatId] ?? []),
    }).catch(() => {});
  }, []);

  // Track approval gates raised by this hook's chats. A chat run's gates carry
  // run id "chat:<installId>" (generic pager chats use the synthetic install id
  // "pager:<chatId>", specialists their real one), so the join is exact. On any
  // change the snapshot re-pushes; the phone renders the gate inside the stream.
  useEffect(() => {
    const chatIdFor = (runId: string) =>
      Object.values(chatsRef.current).find((c) => `chat:${c.installId}` === runId)?.chatId;
    let unGate: (() => void) | undefined;
    let unResolved: (() => void) | undefined;
    let alive = true;
    listen<Gate>("even-gate", (e) => {
      const chatId = chatIdFor(e.payload.runId);
      if (!chatId) return;
      const g = e.payload;
      gatesRef.current[chatId] = [
        ...(gatesRef.current[chatId] ?? []).filter((x) => x.gate_id !== g.gateId),
        {
          gate_id: g.gateId,
          tool: g.tool,
          command: g.command,
          description: g.description,
          cwd: g.cwd,
          kind: g.kind,
        },
      ];
      pushNow(chatId);
    }).then((f) => (alive ? (unGate = f) : f()));
    // "resolved" fires for every terminal state (decided anywhere, or expired),
    // unlike "decided" which only fires for explicit decisions.
    listen<{ gateId: string }>("even-gate-resolved", (e) => {
      for (const [chatId, gates] of Object.entries(gatesRef.current)) {
        if (!gates.some((g) => g.gate_id === e.payload.gateId)) continue;
        gatesRef.current[chatId] = gates.filter((g) => g.gate_id !== e.payload.gateId);
        pushNow(chatId);
      }
    }).then((f) => (alive ? (unResolved = f) : f()));
    return () => {
      alive = false;
      unGate?.();
      unResolved?.();
    };
  }, [pushNow]);

  // Throttle streaming pushes (~10/s) so fast token deltas don't flood the relay;
  // a trailing timer always delivers the final state.
  useEffect(() => {
    const MIN = 100;
    for (const c of Object.values(chats)) {
      const id = c.chatId;
      const gap = Date.now() - (pushLast.current[id] || 0);
      if (gap >= MIN) {
        pushNow(id);
      } else if (!pushTimers.current[id]) {
        pushTimers.current[id] = setTimeout(() => {
          pushTimers.current[id] = null;
          pushNow(id);
        }, MIN - gap);
      }
    }
  }, [chats, pushNow]);

  // Which coding agent runs a chat, switchable mid-chat from the phone (the
  // header picker re-sends chat_open) or Telegram (/agent). The thread carries
  // over: each CLI keeps its own resumable session per chat, and one with none
  // yet gets the thread replayed from Even's transcript. A /model choice
  // belongs to the old agent's catalog, so it is dropped.
  const switchAgent = useCallback(
    (chatId: string, agent: string | undefined) => {
      const c = chatsRef.current[chatId];
      if (!c || (c.agent || undefined) === agent) return;
      delete modelRefs.current[chatId];
      savePagerModels(modelRefs.current);
      delete resolvedAgentRefs.current[chatId];
      const name = agent ? agentLabel(agent) : "the agent's default";
      patchChat(chatId, (x) => ({
        ...x,
        agent,
        title: chatTitle(x.specialist, x.installId, agent, x.cwd, labelsRef.current),
        messages: [
          ...x.messages,
          {
            id: nextId(),
            role: "assistant",
            parts: [{ type: "text", text: `Switched to ${name}. It picks up this conversation from your next message.` }],
          },
        ],
      }));
    },
    [patchChat]
  );

  const openChat = useCallback(async (e: OpenEvent) => {
    const chatId = e.chatId;
    const installId = e.installId || undefined;
    // The user's assistant is not an agent chat: useEaRemote mirrors its one
    // thread to the phone, and it never opens in the Even Agents panel.
    if (installId === "ea") return;
    const agent = e.agent || undefined;
    // Re-opening a chat this hook already runs is an agent switch; its install,
    // folder and messages stay as they are.
    if (chatsRef.current[chatId]) {
      switchAgent(chatId, agent);
      setActiveChatId(chatId);
      return;
    }
    const folder = e.folder || undefined;
    let cwd = folder;
    let title: string;
    let realInstallId: string;
    const specialist = !!installId;
    if (specialist && installId) {
      realInstallId = installId;
      // The user's folder choice from Telegram/Pager takes priority over the
      // specialist's own workspace: a remote launch explicitly selected a folder,
      // so it should run THERE, not wherever the agent was last configured.
      if (!cwd) {
        try {
          const ws = await agentWorkspace(installId);
          if (ws?.path) cwd = ws.path;
        } catch {
          /* fall back to no cwd */
        }
      }
    } else {
      realInstallId = `pager:${chatId}`;
    }
    title = chatTitle(specialist, realInstallId, agent, cwd, labelsRef.current);
    setChats((prev) => ({
      ...prev,
      [chatId]: {
        chatId,
        installId: realInstallId,
        agent,
        cwd,
        title,
        specialist,
        messages: prev[chatId]?.messages ?? [],
        sending: false,
      },
    }));
    setActiveChatId(chatId);
  }, [switchAgent]);

  // `/model` from a remote surface. The phone and Telegram both funnel their
  // text through sendTurn, so handling it here serves both and the agent never
  // sees the command. Answers land in the chat stream like any other message,
  // which is what the phone already renders.
  const runModelCommand = useCallback(
    async (chatId: string, c: PagerChat, text: string) => {
      const say = (msg: string) =>
        patchChat(chatId, (x) => ({
          ...x,
          messages: [
            ...x.messages,
            { id: nextId(), role: "user", parts: [{ type: "text", text }] },
            { id: nextId(), role: "assistant", parts: [{ type: "text", text: msg }] },
          ],
        }));
      const arg = text.replace(/^\/model\b/i, "").trim();
      let catalog;
      try {
        catalog = await agentModels(c.installId);
      } catch {
        say("Could not read the model list for this agent.");
        return;
      }
      const agent = resolvedAgentRefs.current[chatId] || c.agent || "";
      const models = (catalog.find((e) => e.agent === agent) ?? catalog[0])?.models ?? [];
      const current = modelRefs.current[chatId] || "";

      if (!arg) {
        const lines = models.map(
          (m) => `${m.id === current ? "> " : "  "}${m.id || "auto"}: ${m.label}`
        );
        say(
          `Model for this chat: ${current || "auto (agent default)"}\n\n` +
            (lines.length ? lines.join("\n") : "No models listed for this agent.") +
            "\n\nSend /model <id> to change it, /model auto to go back to the default."
        );
        return;
      }
      if (/^(auto|default|reset)$/i.test(arg)) {
        delete modelRefs.current[chatId];
        savePagerModels(modelRefs.current);
        say("Model set to auto (the agent's default). It applies from your next message.");
        return;
      }
      const want = arg.toLowerCase();
      const hit =
        models.find((m) => m.id.toLowerCase() === want) ||
        models.find((m) => m.id.toLowerCase().includes(want)) ||
        models.find((m) => m.label.toLowerCase().includes(want));
      if (!hit || !hit.id) {
        say(`No model matches "${arg}". Send /model to see the list.`);
        return;
      }
      modelRefs.current[chatId] = hit.id;
      savePagerModels(modelRefs.current);
      say(`Model set to ${hit.label} (${hit.id}). It applies from your next message.`);
    },
    [patchChat]
  );

  // `/agent` from a remote surface: list the coding agents this chat can run
  // on, or switch to one. Telegram has no picker, so this is its way in; the
  // phone uses the header picker, which lands in switchAgent too.
  const runAgentCommand = useCallback(
    async (chatId: string, c: PagerChat, text: string) => {
      const say = (msg: string) =>
        patchChat(chatId, (x) => ({
          ...x,
          messages: [
            ...x.messages,
            { id: nextId(), role: "user", parts: [{ type: "text", text }] },
            { id: nextId(), role: "assistant", parts: [{ type: "text", text: msg }] },
          ],
        }));
      const arg = text.replace(/^\/agent\b/i, "").trim().toLowerCase();
      let agents: string[];
      try {
        agents = (await agentModels(c.installId)).map((e) => e.agent);
      } catch {
        say("Could not read the agents installed on this computer.");
        return;
      }
      const current = c.agent || resolvedAgentRefs.current[chatId] || "";
      if (!arg) {
        const lines = agents.map((a) => `${a === current ? "> " : "  "}${a}: ${agentLabel(a)}`);
        say(
          `Agent for this chat: ${c.agent ? agentLabel(c.agent) : current ? `${agentLabel(current)} (default)` : "default"}\n\n` +
            (lines.length ? lines.join("\n") : "No coding agents are installed.") +
            (c.specialist ? "\n\nSend /agent <name> to switch, /agent default to go back." : "\n\nSend /agent <name> to switch.")
        );
        return;
      }
      if (/^(auto|default|reset)$/.test(arg)) {
        if (!c.specialist) {
          say("A coding agent chat has no default. Send /agent <name> to switch.");
          return;
        }
        switchAgent(chatId, undefined);
        return;
      }
      const hit = agents.find((a) => a === arg) || agents.find((a) => agentLabel(a).toLowerCase() === arg);
      if (!hit) {
        say(`No agent called "${arg}" is installed. Send /agent to see the list.`);
        return;
      }
      if (hit === c.agent) {
        say(`This chat already runs on ${agentLabel(hit)}.`);
        return;
      }
      switchAgent(chatId, hit);
    },
    [patchChat, switchAgent]
  );

  // Send one turn into a chat. Shared by the phone (pager-chat "send" event) and
  // the desktop mirror composer.
  const sendTurn = useCallback(
    async (chatId: string, rawText: string) => {
      const text = rawText.trim();
      const c = chatsRef.current[chatId];
      if (!c || !text) return;
      // Allowed mid-turn: it only records a choice for the NEXT message.
      if (/^\/model\b/i.test(text)) {
        await runModelCommand(chatId, c, text);
        return;
      }
      if (/^\/agent\b/i.test(text)) {
        await runAgentCommand(chatId, c, text);
        return;
      }
      if (c.sending) return;
      const rid = nextId();
      const assistantId = nextId();
      patchChat(chatId, (x) => ({
        ...x,
        sending: true,
        messages: [
          ...x.messages,
          { id: nextId(), role: "user", parts: [{ type: "text", text }] },
          { id: assistantId, role: "assistant", parts: [], pending: true },
        ],
      }));

      let unlisten: (() => void) | null = null;
      const stop = () => {
        unlisten?.();
        unlisten = null;
        patchChat(chatId, (x) => ({
          ...x,
          sending: false,
          messages: x.messages.map((m) => (m.id === assistantId ? { ...m, pending: false } : m)),
        }));
      };
      try {
        unlisten = await listen<ChatStreamMsg>("even-agent-chat", (ev) => {
          const p = ev.payload;
          if (p.request_id !== rid) return;
          if (p.agent) resolvedAgentRefs.current[chatId] = p.agent;
          if (p.kind === "session" && p.session_id) {
            const key = p.agent || resolvedAgentRefs.current[chatId] || "";
            sessionRefs.current[chatId] = { ...sessionRefs.current[chatId], [key]: p.session_id };
            savePagerSessions(sessionRefs.current);
            return;
          }
          patchChat(chatId, (x) => ({
            ...x,
            messages: x.messages.map((m) => (m.id === assistantId ? applyStreamEvent(m, p).message : m)),
          }));
          if (p.kind === "done" || p.kind === "error") stop();
        });
        // Continue this chat's session with whichever agent runs it — all three
        // CLIs resume. With no session yet (a first turn, or one the CLI can no
        // longer resume) the backend replays the thread from Even's transcript,
        // so a phone chat is never answered as if it just started.
        const resolved = resolvedAgentRefs.current[chatId] || c.agent || "";
        await chatStart(c.installId, text, {
          requestId: rid,
          cwd: c.cwd,
          agent: c.agent,
          model: modelRefs.current[chatId] || undefined,
          resumeSession: sessionRefs.current[chatId]?.[resolved] || undefined,
          // The assistant knows which surface you're on (and logs it in memory).
          channel: c.installId === "ea" ? (chatId.startsWith("tg-") ? "telegram" : "phone") : undefined,
        });
      } catch (err) {
        patchChat(chatId, (x) => ({
          ...x,
          messages: x.messages.map((m) =>
            m.id === assistantId
              ? { ...m, pending: false, error: true, errorText: `Couldn't start the agent: ${String(err)}` }
              : m
          ),
        }));
        stop();
      }
    },
    [patchChat, runModelCommand, runAgentCommand]
  );

  const closeChat = useCallback((chatId: string) => {
    delete gatesRef.current[chatId];
    // The thread is over: drop its resumable sessions so the persisted map does
    // not grow forever with ids no CLI can resume any more.
    if (sessionRefs.current[chatId]) {
      delete sessionRefs.current[chatId];
      savePagerSessions(sessionRefs.current);
    }
    setChats((prev) => {
      const { [chatId]: _gone, ...rest } = prev;
      return rest;
    });
    // Hand focus to a surviving remote chat instead of stranding it: the strip
    // still shows the sibling, so focus should stay with remote chats.
    setActiveChatId((cur) => {
      if (cur !== chatId) return cur;
      const rest = Object.keys(chatsRef.current).filter((id) => id !== chatId);
      return rest.length ? rest[rest.length - 1] : null;
    });
  }, []);

  // Tab clicks in the Even Agents panel drive this: a remote chat id focuses
  // that chat, null hands focus back to whichever installed agent is active.
  const activateChat = useCallback((chatId: string | null) => {
    setActiveChatId(chatId && chatsRef.current[chatId] ? chatId : null);
  }, []);

  // One listener for all phone-driven chat events.
  useEffect(() => {
    let un: (() => void) | undefined;
    let alive = true;
    listen<PagerChatEvent>("pager-chat", (ev) => {
      const p = ev.payload;
      if (p.action === "open") void openChat(p);
      else if (p.action === "send") void sendTurn(p.chatId, p.text);
      else if (p.action === "close") closeChat(p.chatId);
      // The phone rejoined the broadcast channel and may have missed frames
      // (they're ephemeral). Rust already dropped the dedup keys; re-push
      // every chat's current snapshot so the phone catches up.
      else if (p.action === "sync") {
        for (const id of Object.keys(chatsRef.current)) pushNow(id);
      }
    }).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, [openChat, sendTurn, closeChat, pushNow]);

  const activeChat = activeChatId ? chats[activeChatId] ?? null : null;
  const chatIds = Object.keys(chats);
  return { chats, chatIds, activeChat, activeChatId, activateChat, sendTurn, closeChat };
}
