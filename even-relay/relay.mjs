#!/usr/bin/env node
// Even Mission Control relay — supervise + approve your agent fleet from Telegram.
//
// Outbound-only: this process runs on your machine, long-polls Telegram for
// button taps (getUpdates), and calls each running Even window's localhost
// bridge. No public endpoint, no tunnel, no webhook.
//
//   gate appears (/gate-list) -> Telegram card with [Approve][Deny]
//   you tap -> allowlist check -> POST /gate-decide to that instance's bridge
//   gate decided/expired -> the card is edited to its final state
//
// Auth: a bot token (from @BotFather) + an owner chat-id allowlist. Only the
// paired owner chat can decide. The localhost bridge token is NEVER the remote
// credential — it stays on this machine.
//
// Config:  ~/.even/telegram.json   { botToken, ownerChatId, pairCode }
// Discovers Even windows via ~/.even/bridges/<instanceId>.json (written by the app).
// Run:     node even-relay/relay.mjs

import {
  readFileSync,
  writeFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  chmodSync,
  rmSync,
} from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const EVEN = join(homedir(), ".even");
const CFG = join(EVEN, "telegram.json");
const BRIDGES = join(EVEN, "bridges");
const STATE = join(EVEN, "relay-state.json");
const LOCK = join(EVEN, "relay.lock");

const GATE_POLL_MS = 2000; // how often we scan for new + resolved gates
const NOTIFY_TTL_MS = 3_600_000; // keep finalized cards in state for 1h, then prune

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const tgUrl = (token, m) => `https://api.telegram.org/bot${token}/${m}`;

// ---------- json + perms ----------
function loadJson(p, dflt) {
  try {
    return JSON.parse(readFileSync(p, "utf8"));
  } catch {
    return dflt;
  }
}
function saveJson(p, obj) {
  writeFileSync(p, JSON.stringify(obj, null, 2));
  try {
    chmodSync(p, 0o600);
  } catch {
    /* non-unix */
  }
}

function genCode() {
  const A = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  return Array.from({ length: 6 }, () => A[Math.floor(Math.random() * A.length)]).join("");
}

// ---------- config ----------
function ensureConfig() {
  if (!existsSync(EVEN)) mkdirSync(EVEN, { recursive: true });
  let cfg = loadJson(CFG, null);
  if (!cfg) {
    cfg = { botToken: "", ownerChatId: null, pairCode: genCode() };
    saveJson(CFG, cfg);
    console.error(
      `No relay config — wrote a template to ${CFG}.\n` +
        `  1) Create a bot with @BotFather and put its token in "botToken".\n` +
        `  2) Re-run this relay, then DM your bot:  /pair ${cfg.pairCode}`
    );
    process.exit(1);
  }
  if (!cfg.botToken) {
    console.error(`Set "botToken" in ${CFG} (from @BotFather), then re-run.`);
    process.exit(1);
  }
  if (!cfg.pairCode) {
    cfg.pairCode = genCode();
    saveJson(CFG, cfg);
  }
  return cfg;
}

// ---------- single-run lock ----------
function isAlive(pid) {
  if (!pid) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return e.code === "EPERM"; // exists but not ours
  }
}
function acquireLock() {
  if (existsSync(LOCK)) {
    const pid = loadJson(LOCK, {}).pid;
    if (isAlive(pid)) {
      console.error(`Another relay is already running (pid ${pid}). Exiting.`);
      process.exit(1);
    }
  }
  saveJson(LOCK, { pid: process.pid, startedAt: Date.now() });
}
function releaseLock() {
  try {
    const held = loadJson(LOCK, {});
    if (held.pid === process.pid) rmSync(LOCK);
  } catch {
    /* ignore */
  }
}
process.on("exit", releaseLock);
process.on("SIGINT", () => process.exit(0));
process.on("SIGTERM", () => process.exit(0));

// ---------- persisted relay state ----------
const state = loadJson(STATE, { notified: {}, cb: {}, offset: 0, cbSeq: 0 });
state.notified = state.notified || {};
state.cb = state.cb || {};
state.cbSeq = state.cbSeq || 0;
state.paneSeen = state.paneSeen || {}; // per-pane: last raw tail + surfaced prompt
state.prompts = state.prompts || {}; // telegram messageId -> {instanceId, paneId}
function persist() {
  saveJson(STATE, state);
}
const gateKey = (instanceId, gateId) => `${instanceId}:${gateId}`;
function mkCallback(instanceId, gateId, action) {
  // Opaque, compact id (e.g. "a17") so callback_data stays well under Telegram's
  // 64-byte limit no matter how long the real ids are.
  const id = `${action === "approve" ? "a" : "d"}${++state.cbSeq}`;
  state.cb[id] = { instanceId, gateId, action };
  return id;
}
function dropCallbacks(instanceId, gateId) {
  for (const [k, v] of Object.entries(state.cb)) {
    if (v.instanceId === instanceId && v.gateId === gateId) delete state.cb[k];
  }
}

// ---------- Telegram ----------
async function tg(token, method, params) {
  try {
    const res = await fetch(tgUrl(token, method), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(params || {}),
    });
    return await res.json();
  } catch {
    return { ok: false };
  }
}

// ---------- Even bridges (multi-instance registry) ----------
function liveBridges() {
  let files = [];
  try {
    files = readdirSync(BRIDGES).filter((f) => f.endsWith(".json"));
  } catch {
    return [];
  }
  const out = [];
  for (const f of files) {
    const b = loadJson(join(BRIDGES, f), null);
    if (!b || !b.url || !b.token || !b.instanceId) continue;
    if (b.pid && !isAlive(b.pid)) {
      try {
        rmSync(join(BRIDGES, f)); // prune dead Even windows
      } catch {
        /* ignore */
      }
      continue;
    }
    out.push(b);
  }
  return out;
}
async function bridge(b, path, body) {
  const res = await fetch(b.url + path, {
    method: "POST",
    headers: { "X-Even-Token": b.token, "Content-Type": "application/json" },
    body: JSON.stringify(body || {}),
  });
  return res.json();
}

// ---------- safe rendering (the approval card is a security boundary) ----------
function esc(s) {
  return String(s == null ? "" : s)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}
// Drop chars that could spoof an approval card: C0 control chars (keep \t,\n),
// DEL, zero-width, and bidi-override formatting. Done char-by-char on purpose so
// this source file contains no literal invisible characters.
function isSpoofChar(cp) {
  if (cp === 9 || cp === 10) return false; // keep tab, newline
  if (cp < 32 || cp === 127) return true; // C0 controls + DEL
  if (cp >= 0x200b && cp <= 0x200f) return true; // zero-width + LRM/RLM
  if (cp >= 0x202a && cp <= 0x202e) return true; // bidi embeddings/overrides
  if (cp >= 0x2066 && cp <= 0x2069) return true; // bidi isolates
  if (cp === 0xfeff) return true; // BOM / zero-width no-break
  return false;
}
function safeCmd(s) {
  let out = "";
  for (const ch of String(s || "")) {
    const cp = ch.codePointAt(0);
    if (cp < 32 && cp !== 9 && cp !== 10) out += "·"; // show control as middot
    else if (isSpoofChar(cp)) continue; // strip invisible spoofers
    else out += ch;
  }
  if (out.length > 400) out = out.slice(0, 400) + "…";
  return esc(out);
}
function folder(cwd) {
  if (!cwd) return "";
  const p = String(cwd).replace(/\/+$/, "").split("/");
  return p[p.length - 1] || cwd;
}
function cardText(g) {
  const where = folder(g.cwd) || g.identity || g.runId || "agent";
  const when = g.createdAt ? new Date(g.createdAt).toLocaleTimeString() : "";
  return [
    `⚠️ <b>${esc(where)}</b> needs approval`,
    `agent <code>${esc(g.identity || g.runId || "")}</code> · ${esc(g.tool || "")}${when ? ` · ${esc(when)}` : ""}`,
    "",
    `<pre>${safeCmd(g.command)}</pre>`,
  ].join("\n");
}

// ---------- card lifecycle ----------
async function finalizeCard(cfg, n, status) {
  const label =
    status === "approved"
      ? "✅ approved"
      : status === "expired"
        ? "⌛ auto-denied (timed out)"
        : "⛔ denied";
  await tg(cfg.botToken, "editMessageText", {
    chat_id: n.chatId,
    message_id: n.messageId,
    text: `${n.text}\n\n<b>${label}</b>`,
    parse_mode: "HTML",
  });
  await tg(cfg.botToken, "editMessageReplyMarkup", {
    chat_id: n.chatId,
    message_id: n.messageId,
    reply_markup: { inline_keyboard: [] },
  });
  n.final = true;
  n.finalizedAt = Date.now();
  dropCallbacks(n.instanceId, n.gateId);
  persist();
}

// ---------- poll loop: send new cards, finalize resolved ones ----------
async function pollGates(cfg) {
  if (cfg.ownerChatId == null) return; // not paired yet — nothing to send
  const bridges = liveBridges();

  for (const b of bridges) {
    let r;
    try {
      r = await bridge(b, "/gate-list", {});
    } catch {
      continue; // this Even window is unreachable; try next
    }
    for (const g of (r && r.gates) || []) {
      const key = gateKey(b.instanceId, g.gateId);
      if (state.notified[key]) continue; // idempotent — never double-send a card
      const aId = mkCallback(b.instanceId, g.gateId, "approve");
      const dId = mkCallback(b.instanceId, g.gateId, "deny");
      const text = cardText(g);
      const msg = await tg(cfg.botToken, "sendMessage", {
        chat_id: cfg.ownerChatId,
        text,
        parse_mode: "HTML",
        reply_markup: {
          inline_keyboard: [
            [
              { text: "✅ Approve", callback_data: aId },
              { text: "⛔ Deny", callback_data: dId },
            ],
          ],
        },
      });
      if (msg && msg.ok) {
        state.notified[key] = {
          chatId: cfg.ownerChatId,
          messageId: msg.result.message_id,
          instanceId: b.instanceId,
          gateId: g.gateId,
          text,
          final: false,
        };
        persist();
      } else {
        dropCallbacks(b.instanceId, g.gateId); // send failed — let next pass retry
      }
    }
  }

  // Finalize any open card whose gate is now decided/expired (incl. hook timeout).
  for (const [key, n] of Object.entries(state.notified)) {
    if (n.final) {
      if (n.finalizedAt && Date.now() - n.finalizedAt > NOTIFY_TTL_MS) {
        delete state.notified[key];
        persist();
      }
      continue;
    }
    const b = bridges.find((x) => x.instanceId === n.instanceId);
    if (!b) continue;
    let p;
    try {
      p = await bridge(b, "/gate-poll", { id: n.gateId });
    } catch {
      continue;
    }
    if (p && p.decided) {
      await finalizeCard(cfg, n, p.status || (p.approved ? "approved" : "denied"));
    }
  }
}

// ---------- /status: fleet snapshot on demand (push would be noisy) ----------
async function sendStatus(cfg) {
  const bridges = liveBridges();
  const lines = [];
  for (const b of bridges) {
    let r;
    try {
      r = await bridge(b, "/agents", {});
    } catch {
      continue;
    }
    const active = ((r && r.agents) || []).filter((a) => a.status !== "ended");
    lines.push(`<b>even ${esc(b.instanceId.slice(0, 6))}</b> — ${active.length} active`);
    for (const a of active.slice(0, 12)) {
      const mark = a.stuck ? "⚠️" : a.status === "live" ? "🟢" : "🟡";
      lines.push(
        `${mark} <code>${esc(a.identity || a.run_id || "")}</code> ${esc(a.status)} · ${esc(folder(a.cwd))}`
      );
    }
  }
  await tg(cfg.botToken, "sendMessage", {
    chat_id: cfg.ownerChatId,
    text: lines.length ? lines.join("\n") : "No running agents.",
    parse_mode: "HTML",
  });
}

// ---------- interactive prompt steering (claude + codex) ----------
// The approval gates only catch tool actions; agents also draw their OWN terminal
// prompts (numbered menus, y/n, "type something"). We read the pane tail and, when
// the agent is stable (not writing) and showing a prompt, surface it to Telegram.
// Answers inject `<reply>\r` via run_in_pane — exactly typing the choice at the
// keyboard, so it's agent-agnostic.
function stripAnsi(s) {
  // Char-by-char strip so the source holds no literal ESC bytes: drop CSI
  // (ESC [ ... final byte), OSC (ESC ] ... BEL), short escapes (ESC x), and CR.
  const src = String(s || "");
  let out = "";
  for (let i = 0; i < src.length; ) {
    const c = src.charCodeAt(i);
    if (c === 27) {
      i++;
      if (src[i] === "[") {
        i++;
        while (i < src.length && !/[@-~]/.test(src[i])) i++;
        i++;
      } else if (src[i] === "]") {
        i++;
        while (i < src.length && src.charCodeAt(i) !== 7) i++;
        i++;
      } else {
        i++;
      }
      continue;
    }
    if (c === 13) { i++; continue; } // drop CR
    out += src[i];
    i++;
  }
  return out;
}
function detectPrompt(clean) {
  const tail = clean.split("\n").map((l) => l.replace(/\s+$/, "")).slice(-40);
  const text = tail.join("\n");
  const opts = [];
  const seen = new Set();
  for (const l of tail) {
    const m = l.match(/^\s*[❯›▶◦○●*\s-]*\(?(\d{1,2})[.)]\s*(\S.{0,59})/);
    if (m && !seen.has(m[1])) {
      seen.add(m[1]);
      opts.push({ n: m[1], label: m[2].trim() });
    }
  }
  if (opts.length >= 2) return { kind: "menu", options: opts.slice(0, 9) };
  if (/\(\s*y(es)?\s*\/\s*n(o)?\s*\)|\[y\/n\]/i.test(text)) {
    return { kind: "yesno", options: [{ n: "y", label: "Yes" }, { n: "n", label: "No" }] };
  }
  return null;
}
function mkPromptCb(instanceId, paneId, send) {
  const id = `p${++state.cbSeq}`;
  state.cb[id] = { kind: "prompt", instanceId, paneId, send: String(send) };
  return id;
}
async function injectInput(instanceId, paneId, textToSend) {
  const b = liveBridges().find((x) => x.instanceId === instanceId);
  if (!b) return false;
  try {
    await bridge(b, "/control", { action: "run_in_pane", params: { paneId, text: String(textToSend) } });
    return true;
  } catch {
    return false;
  }
}
async function clearKeyboard(cfg, messageId) {
  await tg(cfg.botToken, "editMessageReplyMarkup", {
    chat_id: cfg.ownerChatId,
    message_id: messageId,
    reply_markup: { inline_keyboard: [] },
  });
}
function promptExcerpt(clean) {
  return clean.split("\n").filter((l) => l.trim()).slice(-18).join("\n").slice(-1500);
}
// Poll each active agent's terminal; surface a stable prompt once.
async function pollPrompts(cfg) {
  if (cfg.ownerChatId == null) return;
  for (const b of liveBridges()) {
    let r;
    try { r = await bridge(b, "/agents", {}); } catch { continue; }
    const agents = ((r && r.agents) || []).filter((a) => a.status !== "ended" && a.pane_id);
    for (const a of agents) {
      let t;
      try { t = await bridge(b, "/terminal", { paneId: a.pane_id }); } catch { continue; }
      const raw = (t && t.output) || "";
      const key = `${b.instanceId}:${a.pane_id}`;
      const prev = state.paneSeen[key] || {};
      if (prev.raw !== raw) {
        // still writing — wait for it to settle before reading a prompt
        state.paneSeen[key] = { raw, sig: prev.sig, msg: prev.msg };
        continue;
      }
      const p = detectPrompt(stripAnsi(raw));
      if (!p) {
        if (prev.msg) {
          await clearKeyboard(cfg, prev.msg);
          delete state.prompts[prev.msg];
        }
        state.paneSeen[key] = { raw, sig: null, msg: null };
        persist();
        continue;
      }
      const sig = p.kind + ":" + p.options.map((o) => o.n + o.label).join("|");
      if (prev.sig === sig && prev.msg) continue; // already surfaced this exact prompt
      if (prev.msg) {
        await clearKeyboard(cfg, prev.msg); // supersede the old card
        delete state.prompts[prev.msg];
      }
      const rows = [];
      let row = [];
      for (const o of p.options) {
        row.push({ text: o.n, callback_data: mkPromptCb(b.instanceId, a.pane_id, o.n) });
        if (row.length === 5) { rows.push(row); row = []; }
      }
      if (row.length) rows.push(row);
      const text =
        `❓ <b>${esc(folder(a.cwd) || a.identity || "agent")}</b> is waiting:\n` +
        `<pre>${esc(promptExcerpt(stripAnsi(raw)))}</pre>\n` +
        `<i>tap a number, or reply to this message to type</i>`;
      const msg = await tg(cfg.botToken, "sendMessage", {
        chat_id: cfg.ownerChatId,
        text,
        parse_mode: "HTML",
        reply_markup: { inline_keyboard: rows },
      });
      if (msg && msg.ok) {
        state.paneSeen[key] = { raw, sig, msg: msg.result.message_id };
        state.prompts[msg.result.message_id] = { instanceId: b.instanceId, paneId: a.pane_id };
        persist();
      }
    }
  }
}
// /tail — peek the active agents' terminals on demand.
async function sendTail(cfg) {
  let any = false;
  for (const b of liveBridges()) {
    let r;
    try { r = await bridge(b, "/agents", {}); } catch { continue; }
    for (const a of ((r && r.agents) || []).filter((x) => x.status !== "ended" && x.pane_id)) {
      let t;
      try { t = await bridge(b, "/terminal", { paneId: a.pane_id }); } catch { continue; }
      any = true;
      await tg(cfg.botToken, "sendMessage", {
        chat_id: cfg.ownerChatId,
        text: `<b>${esc(folder(a.cwd) || a.identity || a.pane_id)}</b>\n<pre>${esc(promptExcerpt(stripAnsi((t && t.output) || "")))}</pre>`,
        parse_mode: "HTML",
      });
    }
  }
  if (!any) await tg(cfg.botToken, "sendMessage", { chat_id: cfg.ownerChatId, text: "No active agents." });
}

// ---------- inbound updates (taps + commands) ----------
async function handleUpdate(cfg, u) {
  if (u.message && typeof u.message.text === "string") {
    const text = u.message.text.trim();
    const chatId = u.message.chat.id;

    if (text.startsWith("/pair")) {
      const code = (text.split(/\s+/)[1] || "").toUpperCase();
      if (cfg.ownerChatId == null && code && code === String(cfg.pairCode).toUpperCase()) {
        cfg.ownerChatId = chatId;
        saveJson(CFG, cfg);
        await tg(cfg.botToken, "sendMessage", {
          chat_id: chatId,
          text: "✅ Paired. Approval requests will arrive here. Send /status anytime.",
        });
      } else if (cfg.ownerChatId === chatId) {
        await tg(cfg.botToken, "sendMessage", { chat_id: chatId, text: "Already paired." });
      } else {
        await tg(cfg.botToken, "sendMessage", {
          chat_id: chatId,
          text: "Pairing failed — wrong code, or already paired to another chat.",
        });
      }
      return;
    }

    if (cfg.ownerChatId !== chatId) return; // allowlist: ignore everyone else
    // Reply to a prompt card → inject the typed text into that agent's pane.
    const replyTo = u.message.reply_to_message && u.message.reply_to_message.message_id;
    if (replyTo && state.prompts[replyTo]) {
      const { instanceId, paneId } = state.prompts[replyTo];
      const ok = await injectInput(instanceId, paneId, text);
      await tg(cfg.botToken, "sendMessage", {
        chat_id: chatId,
        text: ok ? "Sent." : "Couldn't reach that Even window.",
      });
      return;
    }
    if (text.startsWith("/status")) {
      await sendStatus(cfg);
      return;
    }
    if (text.startsWith("/tail")) {
      await sendTail(cfg);
      return;
    }
    return;
  }

  if (u.callback_query) {
    const cq = u.callback_query;
    const fromId = cq.from && cq.from.id;
    // allowlist: only the paired owner may approve/deny
    if (cfg.ownerChatId == null || fromId !== cfg.ownerChatId) {
      await tg(cfg.botToken, "answerCallbackQuery", { callback_query_id: cq.id, text: "Not authorized." });
      return;
    }
    const map = state.cb[cq.data];
    if (!map) {
      await tg(cfg.botToken, "answerCallbackQuery", { callback_query_id: cq.id, text: "This request expired." });
      return;
    }
    // Interactive-prompt button → inject the choice into the agent's pane.
    if (map.kind === "prompt") {
      const ok = await injectInput(map.instanceId, map.paneId, map.send);
      await tg(cfg.botToken, "answerCallbackQuery", {
        callback_query_id: cq.id,
        text: ok ? `Sent ${map.send}` : "Couldn't reach that Even window.",
      });
      return;
    }
    const b = liveBridges().find((x) => x.instanceId === map.instanceId);
    if (!b) {
      await tg(cfg.botToken, "answerCallbackQuery", { callback_query_id: cq.id, text: "That Even window is gone." });
      return;
    }
    const approved = map.action === "approve";
    let res;
    try {
      res = await bridge(b, "/gate-decide", {
        id: map.gateId,
        approved,
        reason: approved ? "approved from Telegram" : "denied from Telegram",
      });
    } catch {
      res = { ok: false };
    }
    const ok = res && res.ok;
    await tg(cfg.botToken, "answerCallbackQuery", {
      callback_query_id: cq.id,
      text: ok ? (approved ? "Approved" : "Denied") : "Already resolved or expired.",
    });
    const n = state.notified[gateKey(map.instanceId, map.gateId)];
    if (n && !n.final) await finalizeCard(cfg, n, approved ? "approved" : "denied");
    return;
  }
}

async function updatesLoop(cfg) {
  for (;;) {
    const r = await tg(cfg.botToken, "getUpdates", { offset: state.offset || 0, timeout: 30 });
    if (!r || !r.ok) {
      await sleep(2000);
      continue;
    }
    for (const u of r.result) {
      state.offset = u.update_id + 1;
      persist();
      try {
        await handleUpdate(cfg, u);
      } catch {
        /* one bad update never kills the loop */
      }
    }
  }
}

// ---------- main ----------
async function main() {
  const cfg = ensureConfig();
  acquireLock();
  const me = await tg(cfg.botToken, "getMe", {});
  if (!me || !me.ok) {
    console.error(`Bot token invalid (getMe failed). Fix "botToken" in ${CFG}.`);
    process.exit(1);
  }
  console.error(
    `Relay up as @${me.result.username}. ` +
      (cfg.ownerChatId
        ? `Paired to chat ${cfg.ownerChatId}.`
        : `Not paired yet — DM the bot:  /pair ${cfg.pairCode}`)
  );
  // gate poll loop (background)
  (async () => {
    for (;;) {
      try {
        await pollGates(cfg);
        await pollPrompts(cfg);
      } catch {
        /* keep polling */
      }
      await sleep(GATE_POLL_MS);
    }
  })();
  // inbound updates (blocks)
  await updatesLoop(cfg);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
