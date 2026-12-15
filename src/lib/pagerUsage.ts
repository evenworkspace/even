// The Usage screen on the phone. The phone asks (usage_get, pager.rs), this
// computer does the sums with the same code as its own Usage screen, and the
// phone only draws: no folder paths and no raw rows leave this computer.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  RANGES, agentUsage, costText, groupRows, limitTone, liveWindows, sum, tokenText, untilText, usageChart, usageNotes, usageTiles, windowName,
  type AgentUsage, type GroupBy,
} from "@/lib/agentUsage";
import { agentLabel } from "@/lib/codingAgents";

/** Rows per list: what a phone screen can use, and far below the relay's cap. */
const MOST = 25;

export function phoneUsage(u: AgentUsage, days: number, reading: boolean, now = Date.now()) {
  const total = sum(u.rows);
  const list = (by: GroupBy) => {
    const all = groupRows(u.rows, by, agentLabel);
    return {
      rows: all.slice(0, MOST).map((g) => ({
        ...(by === "agent" ? { agent: g.key } : {}),
        name: g.name,
        cost: costText(g),
        detail: `${tokenText(g.tokens)} tokens · ${tokenText(g.requests)} ${g.requests === 1 ? "request" : "requests"}`,
      })),
      more: Math.max(0, all.length - MOST),
    };
  };
  return {
    days,
    reading,
    known: u.scanned_at > 0,
    limits: u.limits.map((l) => ({
      agent: l.agent,
      name: agentLabel(l.agent),
      plan: l.plan,
      at: l.at,
      windows: liveWindows(l, now).map((w) => ({ name: windowName(w), pct: Math.round(w.used_pct), tone: limitTone(w.used_pct), resets: untilText(w.resets_at, now) })),
    })),
    tiles: u.rows.length ? usageTiles(total) : [],
    estimated: total.estimated > 0,
    charts: { cost: usageChart(u.rows, "cost", days), tokens: usageChart(u.rows, "tokens", days) },
    groups: { agent: list("agent"), project: list("project"), model: list("model") },
    notes: usageNotes(u, [], total.unpriced, agentLabel),
  };
}

/** What is known at once, then again after reading the agents' files. */
export async function answerUsage(pairingId: string, asked: number) {
  const days = RANGES.some((r) => r.days === asked) ? asked : 30;
  const send = (usage: object) => invoke<void>("pager_send_usage", { pairingId, usage });
  try {
    await send(phoneUsage(await agentUsage(days, false), days, true));
    await send(phoneUsage(await agentUsage(days, true), days, false));
  } catch (e) {
    await send({ days, reading: false, error: String(e) }).catch(() => {});
  }
}

let started = false;
export function startPagerUsage() {
  if (started) return;
  started = true;
  void listen<{ pairingId: string; days: number }>("pager-usage", (e) => void answerUsage(e.payload.pairingId, e.payload.days));
}
