import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { RealtimeChannel } from "@supabase/supabase-js";
import { cloud } from "@/lib/cloud";
import { startPagerUsage } from "@/lib/pagerUsage";

// Agent Pager: approve or deny approval gates from a paired phone.
//
// The desktop encrypts every gate payload before it leaves the machine and
// decrypts every answer (see src-tauri/src/pager.rs). This module is the thin
// UI plumbing: command wrappers for the pairing dialog plus the realtime fast
// path that forwards encrypted phone answers to the backend. The backend's
// poll loop stays the guaranteed fallback, so losing the websocket only adds
// latency, never drops an answer.

export type PairingMeta = {
  pairing_id: string;
  label: string;
  created_at: number;
  capability?: string;
};

export type PagerStatus = {
  disabled_by_policy: boolean;
  pairings: PairingMeta[];
};

export type PairBegin = {
  pairing_id: string;
  pair_code: string;
  qr_url: string;
  expires_at: string;
};

export type PairPoll = { redeemed: boolean; label: string | null };

export const pagerStatus = () => invoke<PagerStatus>("pager_status");
export const pagerPairBegin = () => invoke<PairBegin>("pager_pair_begin");
export const pagerPairPoll = (pairingId: string) =>
  invoke<PairPoll>("pager_pair_poll", { pairingId });
export const pagerPairCancel = (pairingId: string) =>
  invoke<void>("pager_pair_cancel", { pairingId });
export const pagerUnpair = (pairingId: string) => invoke<void>("pager_unpair", { pairingId });
export const pagerTest = () => invoke<number>("pager_test");
export const pagerSetAppearance = (appearance: unknown) =>
  invoke<void>("pager_set_appearance", { appearance });
export const pagerSetCapability = (pairingId: string, capability: "approvals" | "full") =>
  invoke<void>("pager_set_capability", { pairingId, capability });

/** Pairing ids the user allowed to answer payments, saved details, keys and
 *  helper access. Phones paired before 0.0.38 need one click to join. */
export const pagerApprovers = () => invoke<string[]>("pager_approvers");
export const pagerAllowPayments = (pairingId: string) =>
  invoke<void>("pager_allow_payments", { pairingId });

/** Human label for the settings row. */
export function pagerRowLabel(status: PagerStatus | null): string {
  if (!status) return "";
  if (status.disabled_by_policy) return "Managed";
  const n = status.pairings.length;
  if (n === 0) return "Off";
  return n === 1 ? `On, ${status.pairings[0].label || "1 phone"}` : `On, ${n} phones`;
}

// ---------- realtime fast path ----------

let started = false;
const channels = new Map<string, RealtimeChannel>();

async function forwardResponse(payload: unknown) {
  const data = payload as { request_id?: string; ciphertext?: string } | null;
  if (!data?.request_id || !data?.ciphertext) return;
  try {
    await invoke<void>("pager_remote_response", {
      requestId: data.request_id,
      ciphertext: data.ciphertext,
    });
  } catch {
    // Bad or stale blob; the backend logged it and the poll loop still runs.
  }
}

export async function forwardUp(payload: unknown, pairingId: string) {
  const data = payload as { msg_id?: string; ciphertext?: string } | null;
  if (!data?.msg_id || !data?.ciphertext) return;
  try {
    await invoke<void>("pager_remote_up", {
      pairingId,
      msgId: data.msg_id,
      ciphertext: data.ciphertext,
    });
  } catch {
    // Bad or stale blob; the backend logged it and the poll loop still runs.
  }
}

async function syncChannels() {
  let status: PagerStatus;
  try {
    status = await pagerStatus();
  } catch {
    return;
  }
  const wanted = new Set(
    status.disabled_by_policy ? [] : status.pairings.map((p) => p.pairing_id)
  );
  for (const [id, channel] of channels) {
    if (!wanted.has(id)) {
      void cloud.removeChannel(channel);
      channels.delete(id);
    }
  }
  for (const id of wanted) {
    if (channels.has(id)) continue;
    const channel = cloud
      .channel(`pager-${id}`)
      .on("broadcast", { event: "response" }, (message) => {
        void forwardResponse(message.payload);
      })
      .on("broadcast", { event: "up" }, (message) => {
        void forwardUp(message.payload, id);
      });
    channel.subscribe();
    channels.set(id, channel);
  }
}

/**
 * Idempotent: subscribe to each pairing's broadcast topic and keep the set in
 * step with pairings as they come and go (backend emits "pager-changed").
 */
export function startPagerRealtime() {
  if (started) return;
  started = true;
  startPagerUsage();
  void syncChannels();
  void listen("pager-changed", () => {
    void syncChannels();
  });
}
