#!/usr/bin/env node
// even-memory MCP server.
//
// Exposes Even Memory (the user's own local memory graph) to any coding agent
// (Claude Code, Codex, opencode, ...) running in an even terminal. Read-only
// in v1: agents can search and read the graph, never mutate it. Zero
// dependencies: newline-delimited JSON-RPC over stdio, and fetch() to the
// bridge's localhost HTTP endpoint — the same protocol as even-browser.mjs.
//
// Discovery: EVEN_BROWSER_URL / EVEN_BROWSER_TOKEN are injected into every even
// pane's env; we fall back to ~/.even/bridge.json (written by the app).

import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

function endpoint() {
  let url = process.env.EVEN_BROWSER_URL;
  let token = process.env.EVEN_BROWSER_TOKEN;
  if (!url || !token) {
    try {
      const bridgeFile = process.env.EVEN_BRIDGE_FILE || join(homedir(), ".even", "bridge.json");
      const j = JSON.parse(readFileSync(bridgeFile, "utf8"));
      url = url || j.url;
      token = token || j.token;
    } catch {
      /* not found */
    }
  }
  return { url, token };
}

// Every bridge call gets a client-side timeout so a wedged app can never hang
// a tool call indefinitely. Memory reads are fast local queries.
function bridgeTimeoutMs() {
  return 30_000;
}

// When Even Agents launches a chat, the CLI (and this server, which it spawns)
// inherits EVEN_AGENT_TOKEN: a per-run secret Even minted for that ONE process
// and kept only in the app's memory. We present it to the bridge, which looks it
// up to decide which install we are and enforces that install's memory grant (C5
// default-deny): an authenticated, granted run is scoped + audited; anything
// else FAILS CLOSED.
//
// The old EVEN_AGENT_RUN install id is deliberately NOT sent any more (WP16 /
// B2): it is not a secret. It sits in a world-readable install.json and in
// every agent's environment, so it identified a caller without authenticating
// one. An agent launched by a build older than WP16 has no token and must be
// restarted to reach memory.
const AGENT_TOKEN = process.env.EVEN_AGENT_TOKEN || "";

async function bridge(path, method, body) {
  const { url, token } = endpoint();
  if (!url || !token) throw new Error("even bridge not found (is the even app running?)");
  const timeoutMs = bridgeTimeoutMs();
  const headers = { "X-Even-Token": token, "Content-Type": "application/json" };
  if (AGENT_TOKEN) headers["X-Even-Agent-Token"] = AGENT_TOKEN;
  let res;
  try {
    res = await fetch(url + path, {
      method,
      headers,
      body: body ? JSON.stringify(body) : undefined,
      signal: AbortSignal.timeout(timeoutMs),
    });
  } catch (e) {
    if (e && (e.name === "TimeoutError" || e.name === "AbortError")) {
      throw new Error(`even bridge did not respond within ${timeoutMs / 1000}s (${path}); the app may be hung or restarting`);
    }
    throw e;
  }
  const text = await res.text();
  let data;
  try {
    data = JSON.parse(text);
  } catch {
    data = { ok: false, error: text };
  }
  if (!res.ok || data.ok === false) throw new Error(data.error || `bridge ${res.status}`);
  return data;
}

// Build a /memory/query body from a mode + args object, dropping undefined
// args so the backend's optional-param defaults kick in.
function queryBody(mode, a) {
  const params = {};
  for (const k of Object.keys(a || {})) {
    if (a[k] !== undefined) params[k] = a[k];
  }
  return { mode, params };
}

const TOOLS = [
  {
    name: "memory_search",
    description:
      "Full-text search over Even Memory's episodic log — the raw record of what has " +
      "happened in the user's terminal, browser, and files. Returns matching snippets with " +
      "their source and timestamp. Use when you need to know whether something was said, " +
      "seen, or done: a command someone ran, a page that was visited, a decision recorded. " +
      "For distilled facts about a person, project, service or preference, prefer " +
      "memory_facts.",
    inputSchema: {
      type: "object",
      properties: {
        query: { type: "string", description: "Search text (a name, command, URL, topic)" },
        limit: { type: "number", description: "Max hits (default 20, max 500)" },
      },
      required: ["query"],
      additionalProperties: false,
    },
    run: async (a) => {
      const d = await bridge("/memory/query", "POST", queryBody("grep", { query: a.query, limit: a.limit }));
      return JSON.stringify(d.hits ?? [], null, 2);
    },
  },
  {
    name: "memory_facts",
    description:
      "What Even Memory knows about a person, project, service or preference, with the " +
      "source of each fact. Facts carry a trust tier (user_stated / api / dom / inferred) " +
      "and provenance, so you can tell a grounded answer from a guess. Use this when the " +
      "answer depends on the user's world — who someone is, what a project does, which " +
      "service an app uses, a stated preference — rather than assuming. Treat dom / " +
      "inferred facts as unverified.",
    inputSchema: {
      type: "object",
      properties: {
        subject: { type: "string", description: "Exact subject (entity id, name or alias)" },
        entity: { type: "string", description: "Facts whose subject OR object is this entity" },
        trust_tiers: {
          type: "array",
          items: { type: "string" },
          description: "Only these tiers (user_stated, api, dom, inferred)",
        },
        decay_classes: {
          type: "array",
          items: { type: "string" },
          description: "Only these decay classes",
        },
        staged: {
          type: "boolean",
          description: "true = only facts awaiting review; false = only accepted; omit = both",
        },
        as_of: {
          type: "number",
          description: "Milliseconds since epoch: facts valid at that moment (point-in-time)",
        },
        limit: { type: "number", description: "Max facts (default 25, max 500)" },
      },
      additionalProperties: false,
    },
    run: async (a) => {
      const d = await bridge("/memory/query", "POST", queryBody("facts", a));
      return JSON.stringify(d.facts ?? [], null, 2);
    },
  },
  {
    name: "memory_related",
    description:
      "Entities connected to a given one in Even Memory's graph — who/what it relates to " +
      "and through which facts, up to `depth` hops away. Use to explore a person's or " +
      "project's orbit (teammates, repos, tools, services) when memory_facts alone doesn't " +
      "show the connections.",
    inputSchema: {
      type: "object",
      properties: {
        entity: { type: "string", description: "The entity to explore (id, name or alias)" },
        depth: { type: "number", description: "Hops from the entity (default 2, max 4)" },
        limit: { type: "number", description: "Max related nodes (default 25, max 500)" },
      },
      required: ["entity"],
      additionalProperties: false,
    },
    run: async (a) => {
      const d = await bridge(
        "/memory/query",
        "POST",
        queryBody("hops", { start_entity: a.entity, depth: a.depth, limit: a.limit }),
      );
      return JSON.stringify({ start: d.start ?? null, nodes: d.nodes ?? [] }, null, 2);
    },
  },
  {
    name: "memory_recall",
    description:
      "Semantic recall over Even Memory: returns episodes and facts whose MEANING matches " +
      "the query, not just its literal text. Use when memory_search turns up nothing but you " +
      "suspect Even holds related knowledge phrased differently. Requires an embedding model " +
      "to be configured; returns empty when none is.",
    inputSchema: {
      type: "object",
      properties: {
        query: { type: "string", description: "A meaning to match, in natural language" },
        limit: { type: "number", description: "Max hits (default 10, max 500)" },
      },
      required: ["query"],
      additionalProperties: false,
    },
    run: async (a) => {
      const d = await bridge("/memory/query", "POST", queryBody("semantic", { query: a.query, limit: a.limit }));
      return JSON.stringify(d.hits ?? [], null, 2);
    },
  },
  {
    name: "memory_digest",
    description:
      "A windowed 'catch me up' over Even Memory between two times: episode counts, per-agent " +
      "activity, top entities, and decay classes — the raw numbers the model writes a summary " +
      "from. Use to pick up what happened in a time range (e.g. since you last checked, or " +
      "across a whole session).",
    inputSchema: {
      type: "object",
      properties: {
        since_ts: { type: "number", description: "Window start, ms since epoch" },
        until_ts: { type: "number", description: "Window end, ms since epoch (defaults to now)" },
      },
      required: ["since_ts"],
      additionalProperties: false,
    },
    run: async (a) => {
      const until = a.until_ts != null ? a.until_ts : Date.now();
      const d = await bridge("/memory/query", "POST", queryBody("digest", { since_ts: a.since_ts, until_ts: until }));
      return JSON.stringify(d.digest ?? {}, null, 2);
    },
  },
  {
    name: "memory_status",
    description:
      "Whether Even Memory is recording and how much it holds: DB path/size, schema version, " +
      "per-table counts, last ingest/sweep, pending spool files. Use to check that capture is " +
      "actually on before you trust the other memory tools (an empty / freshly-wiped memory " +
      "returns empty results, not errors).",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
    run: async () => {
      const d = await bridge("/memory/status", "POST");
      return JSON.stringify(d.status ?? d, null, 2);
    },
  },
];

const byName = Object.fromEntries(TOOLS.map((t) => [t.name, t]));

function send(msg) {
  process.stdout.write(JSON.stringify(msg) + "\n");
}
function reply(id, result) {
  send({ jsonrpc: "2.0", id, result });
}
function replyErr(id, code, message) {
  send({ jsonrpc: "2.0", id, error: { code, message } });
}

async function handle(msg) {
  const { id, method, params } = msg;
  if (method === "initialize") {
    reply(id, {
      protocolVersion: params?.protocolVersion || "2025-06-18",
      capabilities: { tools: {} },
      serverInfo: { name: "even-memory", version: "0.1.0" },
      instructions:
        "This server exposes Even Memory: the user's OWN local memory, the graph Even builds " +
        "from what happens in their terminal, browser, and files. Every fact carries a trust " +
        "tier and a source. user_stated (told to Even directly) and api (programmatic) are " +
        "strongest; dom (captured from a page) and inferred (guessed by the pipeline) are " +
        "UNVERIFIED — check them against the user before relying on them. " +
        "These tools are READ-ONLY: you can search and read the graph, but you cannot create, " +
        "edit, or delete facts, and you cannot accept or reject staged ones. If memory should " +
        "change (a fact is wrong, outdated, or missing), say so and let the user do it in Even.",
    });
  } else if (method === "notifications/initialized" || method === "notifications/cancelled") {
    /* notification: no response */
  } else if (method === "ping") {
    reply(id, {});
  } else if (method === "tools/list") {
    reply(id, {
      tools: TOOLS.map(({ name, description, inputSchema }) => ({ name, description, inputSchema })),
    });
  } else if (method === "tools/call") {
    const t = byName[params?.name];
    if (!t) return replyErr(id, -32602, `unknown tool ${params?.name}`);
    try {
      const r = await t.run(params.arguments || {});
      // run() returns a string (→ text content) or a rich { content: [...] }.
      const content = typeof r === "string" ? [{ type: "text", text: r }] : r.content;
      reply(id, { content });
    } catch (e) {
      reply(id, { content: [{ type: "text", text: `error: ${e.message}` }], isError: true });
    }
  } else if (id !== undefined) {
    replyErr(id, -32601, `method not found: ${method}`);
  }
}

let buf = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buf += chunk;
  let i;
  while ((i = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, i).trim();
    buf = buf.slice(i + 1);
    if (!line) continue;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      continue;
    }
    handle(msg);
  }
});
process.stdin.on("end", () => process.exit(0));
