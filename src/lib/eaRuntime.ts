// The assistant's always-on wiring, mounted once at the app root regardless of
// which view is showing: routines fire turns, Telegram messages reach the
// assistant and get their answers back, the assistant can switch the view and
// set up companies (Space + pinned folder). Cmd/Ctrl+Shift+J is in App's
// shortcut table (toggle-assistant).

import { useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { partsText } from "@/lib/agentChat";
import { getSnapshot, isStreaming, subscribe } from "@/lib/agentChatStore";
import { EA_ID, eaCompanies, eaRemoteCommand, eaRoutineResult, openCompany, sendToEa, setMode, type Company } from "@/lib/ea";
import { ensureSpace } from "@/lib/workspaces";

type Pending = { marker: string; kind: "routine"; id?: string };
const pending: Pending[] = [];

function settle() {
  if (!pending.length || isStreaming(EA_ID)) return;
  const msgs = getSnapshot(EA_ID).messages;
  for (let p = pending.length - 1; p >= 0; p--) {
    const item = pending[p];
    let ui = -1;
    for (let i = msgs.length - 1; i >= 0; i--) {
      if (msgs[i].role === "user" && partsText(msgs[i].parts) === item.marker) {
        ui = i;
        break;
      }
    }
    if (ui === -1) continue;
    const reply = msgs.slice(ui + 1).find((m) => m.role === "assistant" && !m.pending);
    if (!reply) continue;
    pending.splice(p, 1);
    const text = reply.error ? `Error: ${reply.errorText ?? "the turn failed"}` : partsText(reply.parts).trim();
    if (item.kind === "routine" && item.id) {
      const summary = text.split("\n").filter(Boolean).pop() ?? "";
      void eaRoutineResult(item.id, summary).catch(() => {});
    }
  }
}

export function useEaRuntime() {
  useEffect(() => {
    const unsub = subscribe(settle);
    const uns: Promise<() => void>[] = [];

    uns.push(
      listen<{ id: string; name: string; task: string }>("ea-routine", (e) => {
        const marker = `[Routine: ${e.payload.name}] ${e.payload.task}`;
        pending.push({ marker, kind: "routine", id: e.payload.id });
        sendToEa(marker, "routine");
      }),
    );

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
      listen<{ runId: string; paneId: string; task: string; note: string; state: string }>("ea-agent-update", (e) => {
        const p = e.payload;
        const what = p.state === "ended" ? "has finished (its pane closed)" : "went quiet, so it is probably done or waiting for input";
        const task = (p.task || "").replace(/[\]\n]/g, " ").slice(0, 80);
        sendToEa(
          `[Agent update: ${task}] The agent in pane ${p.paneId} (run ${p.runId}) ${what}. Read it with even_terminal_read and decide the next step${p.note ? ` (your note: ${p.note})` : ""}.`,
          "routine",
        );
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
      unsub();
      uns.forEach((u) => void u.then((f) => f()));
    };
  }, []);
}
