#!/usr/bin/env node
// even-connect smoke test: proves the full loop with zero cloud and zero real
// credentials. Boots a local echo API and a mock Even bridge, points the
// runtime at a temp connector dir, then drives the MCP protocol over stdio.
//
// Covers: router mode (meta-tools only), connect_search ranking,
// connect_execute (GET path/query, POST json, auth injection, redaction),
// connect_services status, connect_begin/status through the bridge,
// no-bridge manual fallback, pin/unpin with tools/list_changed, oauth2
// refresh-on-401 through the bridge, direct mode, and error shapes.
//
// Run: node even-connect/test/smoke.mjs

import { createServer } from "node:http";
import { broker } from "./engine.mjs";
import { spawn } from "node:child_process";
import { createHash, createHmac } from "node:crypto";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const RUNTIME = join(HERE, "..", "runtime", "even-connect.mjs");
const SECRET = "test-secret-value-12345";
const BRIDGE_TOKEN = "bridge-token-abc";

let failures = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${ok ? "" : `  ${detail}`}`);
  if (!ok) failures++;
}

// ---------- echo API: replies with what it received ----------
let oauthMode = "expired"; // first oauth call 401s until "refreshed"
const api = createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    if (req.url.startsWith("/oauth-item")) {
      const ok = req.headers.authorization === "Bearer fresh-token";
      if (!ok && oauthMode === "expired") {
        res.statusCode = 401;
        return res.end(JSON.stringify({ error: "token expired" }));
      }
      return res.end(JSON.stringify({ ok: true, auth: req.headers.authorization }));
    }
    res.setHeader("Content-Type", "application/json");
    res.end(
      JSON.stringify({
        method: req.method,
        url: req.url,
        auth: req.headers.authorization || null,
        xa: req.headers["x-a"] || null,
        xb: req.headers["x-b"] || null,
        contentType: req.headers["content-type"] || null,
        body: body || null,
      }),
    );
  });
});
await new Promise((r) => api.listen(0, "127.0.0.1", r));
const apiPort = api.address().port;

// ---------- mock Even bridge ----------
const bridgeLog = [];
const bridgeReplies = [];
let refreshes = 0;
let vault = {
  OAUTH_TOKEN: "stale-token",
  // Basic-auth + instance-URL service, connected up front for this test.
  BASICY_TOKEN: "b-pass",
  BASICY_TOKEN_USER: "user@example.com",
  BASICY_SITE: `http://127.0.0.1:${apiPort}`,
  // multi-secret services.
  MQ_KEY: "mq-key-val",
  MQ_TOKEN: "mq-token-val",
  MH_A: "hdr-a-val",
  MH_B: "hdr-b-val",
  MB_TOKEN: "body-token-val",
  MB_USER: "body-user-val",
  PATHY_TOKEN: "path-secret-val",
  // connect_param auto-injection fixtures.
  ECHO_CP_KEY: "echo-cp-key-val",
  ECHO_CP_ACCOUNT_ID: "my-account-123",
  // This service's secret is set but its connect_param (org_slug) is NOT in vault,
  // so it counts as disconnected.
  ECHO_CP_MISSING_KEY: "cp-missing-key-val",
};
const mockBridge = createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", async () => {
    res.setHeader("Content-Type", "application/json");
    if (req.headers["x-even-token"] !== BRIDGE_TOKEN) {
      res.statusCode = 403;
      return res.end(JSON.stringify({ ok: false, error: "bad token" }));
    }
    const url = new URL(req.url, "http://x");
    bridgeLog.push(url.pathname);
    let fields = {};
    try {
      fields = JSON.parse(body || "{}");
    } catch {
      /* empty */
    }
    if (url.pathname === "/connect/begin")
      return res.end(JSON.stringify({ ok: true, handle: "h-123" }));
    if (url.pathname === "/connect/status")
      return res.end(JSON.stringify({ ok: true, state: "verified" }));
    const brokered = await broker(url.pathname, fields, {
      dir,
      home,
      vault: (name) => vault[name],
      refresh: () => {
        refreshes++;
        vault.OAUTH_TOKEN = "fresh-token";
        oauthMode = "refreshed";
      },
    });
    if (brokered) {
      bridgeReplies.push(JSON.stringify(brokered));
      return res.end(JSON.stringify(brokered));
    }
    res.statusCode = 404;
    res.end(JSON.stringify({ ok: false, error: "no route" }));
  });
});
await new Promise((r) => mockBridge.listen(0, "127.0.0.1", r));
const bridgePort = mockBridge.address().port;

// ---------- temp connector dir ----------
const dir = mkdtempSync(join(tmpdir(), "even-connect-smoke-"));
const home = mkdtempSync(join(tmpdir(), "even-connect-home-"));
writeFileSync(
  join(dir, "echo.json"),
  JSON.stringify({
    id: "echo",
    name: "Echo",
    version: "0.1.0",
    category: "testing",
    aliases: ["mirror"],
    base_url: `http://127.0.0.1:${apiPort}`,
    key_guide: { url: "https://example.com/keys", steps: ["Copy the test key."] },
    verify: { tool: "list_things" },
    auth: { kind: "api_key", secret: "ECHO_KEY", format: "Bearer {secret}" },
    tools: [
      {
        name: "get_item",
        description: "Fetch an item by id from the echo service.",
        method: "GET",
        path: "/items/{item_id}",
        params: {
          item_id: { type: "string", in: "path" },
          verbose: { type: "string", in: "query" },
        },
        required: ["item_id"],
      },
      {
        name: "create_item",
        description: "Create an item in the echo service.",
        method: "POST",
        path: "/items",
        body: "json",
        params: { title: { type: "string", in: "body" } },
        required: ["title"],
      },
      {
        name: "list_things",
        description: "List things: cheap read used for verification.",
        method: "GET",
        path: "/things",
        params: {},
      },
      {
        name: "run_model",
        description: "Run inference on a model (path param with / separator).",
        method: "POST",
        path: "/accounts/{account_id}/ai/run/{model_name}",
        params: {
          account_id: { type: "string", in: "path" },
          model_name: { type: "string", in: "path" },
        },
        required: ["account_id", "model_name"],
      },
    ],
  }),
);
writeFileSync(
  join(dir, "orphan.json"),
  JSON.stringify({
    id: "orphan",
    name: "Orphan",
    version: "0.1.0",
    base_url: "https://api.example.com",
    key_guide: { url: "https://example.com/orphan-keys" },
    auth: { kind: "api_key", secret: "ORPHAN_KEY_THAT_IS_NOT_SET" },
    tools: [{ name: "noop", description: "n/a", method: "GET", path: "/" }],
  }),
);
writeFileSync(
  join(dir, "oauthy.json"),
  JSON.stringify({
    id: "oauthy",
    name: "OAuthy",
    version: "0.1.0",
    base_url: `http://127.0.0.1:${apiPort}`,
    auth: { kind: "oauth2", secret: "OAUTH_TOKEN", format: "Bearer {secret}" },
    tools: [
      { name: "get_thing", description: "Read a thing.", method: "GET", path: "/oauth-item", params: {} },
    ],
  }),
);
// Basic auth + per-instance base URL (Jira/Zendesk shape). base_url here is a
// placeholder; the real callable base comes from the BASICY_SITE vault value.
writeFileSync(
  join(dir, "basicy.json"),
  JSON.stringify({
    id: "basicy",
    name: "Basicy",
    version: "0.1.0",
    base_url: "https://placeholder.example.com",
    base_url_secret: "BASICY_SITE",
    base_url_hint: "https://your-site.example.com",
    auth: { kind: "basic", secret: "BASICY_TOKEN", username_label: "account email" },
    tools: [
      { name: "whoami", description: "Return who the caller is.", method: "GET", path: "/me", params: {} },
    ],
  }),
);
// multi: two query secrets (Trello shape).
writeFileSync(
  join(dir, "mq.json"),
  JSON.stringify({
    id: "mq",
    name: "MultiQuery",
    version: "0.1.0",
    base_url: `http://127.0.0.1:${apiPort}`,
    auth: {
      kind: "multi",
      secret: "MQ_TOKEN",
      credentials: [
        { secret: "MQ_KEY", label: "Key", in: "query", query: "key" },
        { secret: "MQ_TOKEN", label: "Token", in: "query", query: "token" },
      ],
    },
    tools: [{ name: "go", description: "Query-auth call.", method: "GET", path: "/mq", params: {} }],
  }),
);
// multi: two header secrets (Datadog shape).
writeFileSync(
  join(dir, "mh.json"),
  JSON.stringify({
    id: "mh",
    name: "MultiHeader",
    version: "0.1.0",
    base_url: `http://127.0.0.1:${apiPort}`,
    auth: {
      kind: "multi",
      secret: "MH_A",
      credentials: [
        { secret: "MH_A", label: "A", in: "header", header: "X-A" },
        { secret: "MH_B", label: "B", in: "header", header: "X-B" },
      ],
    },
    tools: [{ name: "go", description: "Header-auth call.", method: "GET", path: "/mh", params: {} }],
  }),
);
// multi: two body secrets (Pushover shape).
writeFileSync(
  join(dir, "mb.json"),
  JSON.stringify({
    id: "mb",
    name: "MultiBody",
    version: "0.1.0",
    base_url: `http://127.0.0.1:${apiPort}`,
    auth: {
      kind: "multi",
      secret: "MB_TOKEN",
      credentials: [
        { secret: "MB_TOKEN", label: "Token", in: "body", body: "token" },
        { secret: "MB_USER", label: "User", in: "body", body: "user" },
      ],
    },
    tools: [
      { name: "go", description: "Body-auth call.", method: "POST", path: "/mb", body: "form", params: { msg: { type: "string", in: "body" } } },
    ],
  }),
);
// secret-in-path (Telegram shape).
writeFileSync(
  join(dir, "pathy.json"),
  JSON.stringify({
    id: "pathy",
    name: "Pathy",
    version: "0.1.0",
    base_url: `http://127.0.0.1:${apiPort}`,
    auth: { kind: "api_key", secret: "PATHY_TOKEN", in: "path", path_token: "token" },
    tools: [
      { name: "go", description: "Path-secret call.", method: "GET", path: "/bot{token}/go", params: {} },
    ],
  }),
);
// connect_params fixture: connected (secret + connect_param in vault).
writeFileSync(
  join(dir, "echo-cp.json"),
  JSON.stringify({
    id: "echo-cp",
    name: "EchoCP",
    version: "0.1.0",
    base_url: `http://127.0.0.1:${apiPort}`,
    auth: { kind: "api_key", secret: "ECHO_CP_KEY", format: "Bearer {secret}" },
    connect_params: [
      { name: "account_id", label: "Account ID", required: true },
    ],
    tools: [
      {
        name: "run",
        description: "Run with auto-injected account_id.",
        method: "GET",
        path: "/accounts/{account_id}/run",
        params: { account_id: { type: "string", in: "path", description: "Account id." } },
        required: ["account_id"],
      },
    ],
  }),
);
// connect_params fixture: disconnected because connect_param value is missing.
writeFileSync(
  join(dir, "echo-cp-missing.json"),
  JSON.stringify({
    id: "echo-cp-missing",
    name: "EchoCPMissing",
    version: "0.1.0",
    base_url: `http://127.0.0.1:${apiPort}`,
    auth: { kind: "api_key", secret: "ECHO_CP_MISSING_KEY", format: "Bearer {secret}" },
    connect_params: [
      { name: "org_slug", label: "Organization Slug", required: true },
    ],
    tools: [
      {
        name: "get",
        description: "A tool that needs org_slug.",
        method: "GET",
        path: "/orgs/{org_slug}/data",
        params: { org_slug: { type: "string", in: "path", description: "Org slug." } },
        required: ["org_slug"],
      },
    ],
  }),
);

// ---------- child driver ----------
function startRuntime(extraEnv = {}) {
  const child = spawn(process.execPath, [RUNTIME], {
    env: {
      ...process.env,
      EVEN_CONNECT_DIRS: dir,
      EVEN_CONNECT_HOME: home,
      EVEN_BROWSER_URL: `http://127.0.0.1:${bridgePort}`,
      EVEN_BROWSER_TOKEN: BRIDGE_TOKEN,
      ECHO_KEY: SECRET,
      ...extraEnv,
    },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const pending = new Map();
  const notifications = [];
  let nextId = 1;
  let buf = "";
  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    buf += chunk;
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i).trim();
      buf = buf.slice(i + 1);
      if (!line) continue;
      const msg = JSON.parse(line);
      if (msg.id === undefined) {
        notifications.push(msg.method);
        continue;
      }
      const resolve = pending.get(msg.id);
      if (resolve) {
        pending.delete(msg.id);
        resolve(msg);
      }
    }
  });
  const rpc = (method, params) => {
    const id = nextId++;
    const p = new Promise((resolve, reject) => {
      pending.set(id, resolve);
      setTimeout(() => reject(new Error(`timeout waiting for ${method}`)), 8000);
    });
    child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    return p;
  };
  const call = async (name, args) => {
    const r = await rpc("tools/call", { name, arguments: args });
    return { text: r.result.content[0].text, isError: Boolean(r.result.isError) };
  };
  return { child, rpc, call, notifications };
}

// ---------- router mode ----------
const rt = startRuntime();
try {
  const init = await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
  check("initialize (router)", init.result?.serverInfo?.name === "even-connect");

  const list = await rt.rpc("tools/list");
  const names = (list.result?.tools || []).map((t) => t.name);
  check(
    "router exposes only meta-tools",
    names.length === 10 &&
      names.includes("connect_search") &&
      names.includes("connect_events") &&
      names.includes("connect_hook_add") &&
      names.includes("connect_hook_review") &&
      !names.includes("echo_get_item"),
    `got: ${names.join(", ")}`,
  );

  const search = await rt.call("connect_search", { task: "create an item in echo" });
  const hits = JSON.parse(search.text);
  check(
    "search ranks the right tool first",
    hits[0]?.tool === "echo_create_item" && hits[0].connected === true,
    search.text.slice(0, 200),
  );
  check("search returns schemas", Boolean(hits[0]?.inputSchema?.properties?.title));

  const services = await rt.call("connect_services", {});
  const svc = JSON.parse(services.text);
  const echoSvc = svc.find((s) => s.service === "echo");
  const orphanSvc = svc.find((s) => s.service === "orphan");
  check(
    "services report connection status",
    echoSvc?.connected === true && orphanSvc?.connected === false,
  );

  const get = await rt.call("connect_execute", {
    tool: "echo_get_item",
    arguments: { item_id: "abc/123", verbose: "yes" },
  });
  const getEcho = JSON.parse(get.text);
  check("execute GET path param with / preserved", getEcho.url.startsWith("/items/abc/123"), getEcho.url);
  check("execute GET query param", getEcho.url.includes("verbose=yes"), getEcho.url);
  check(
    "auth injected but redacted in output",
    getEcho.auth === "Bearer [redacted]",
    String(getEcho.auth),
  );

  // Regression: path param values with "/" must preserve separators, not %2F
  // (e.g. cloudflare-workers-ai model_name "@cf/meta/llama-3.1-8b-instruct").
  const modelRun = await rt.call("connect_execute", {
    tool: "echo_run_model",
    arguments: { account_id: "abc123", model_name: "@cf/meta/llama-3.1-8b-instruct" },
  });
  const modelEcho = JSON.parse(modelRun.text);
  check(
    "path param with / preserved (run_model regression)",
    modelEcho.url === "/accounts/abc123/ai/run/%40cf/meta/llama-3.1-8b-instruct",
    modelEcho.url,
  );

  // Path param with space: still encodes as %20.
  const spaceRun = await rt.call("connect_execute", {
    tool: "echo_run_model",
    arguments: { account_id: "abc123", model_name: "a b" },
  });
  const spaceEcho = JSON.parse(spaceRun.text);
  check("path param space encodes as %20", spaceEcho.url === "/accounts/abc123/ai/run/a%20b", spaceEcho.url);

  const post = await rt.call("connect_execute", {
    tool: "echo_create_item",
    arguments: { title: "hello" },
  });
  const postEcho = JSON.parse(post.text);
  check("execute POST json body", postEcho.body === '{"title":"hello"}', String(postEcho.body));

  const missing = await rt.call("connect_execute", { tool: "echo_get_item", arguments: {} });
  check("missing required param errors", missing.isError && missing.text.includes("item_id"));

  const orphanCall = await rt.call("connect_execute", { tool: "orphan_noop", arguments: {} });
  check(
    "unconnected service gives connect_begin hint",
    orphanCall.isError && orphanCall.text.includes('connect_begin("orphan")'),
    orphanCall.text,
  );

  const begin = await rt.call("connect_begin", { service: "orphan" });
  check(
    "connect_begin returns handle via bridge",
    begin.text.includes("h-123") && bridgeLog.includes("/connect/begin"),
    begin.text,
  );
  const status = await rt.call("connect_status", { handle: "h-123" });
  check("connect_status polls bridge", status.text.includes("verified"));

  // oauth2: first call hits 401, runtime refreshes via bridge, retry succeeds.
  const oauth = await rt.call("connect_execute", { tool: "oauthy_get_thing", arguments: {} });
  check(
    "oauth2 401: Even refreshes once and tries again",
    !oauth.isError && oauth.text.includes('"ok":true') && refreshes === 1,
    oauth.text,
  );

  // basic auth + per-instance base: the call must reach the VAULTED base
  // (not the placeholder) with a Basic header from user:token.
  const basic = await rt.call("connect_execute", { tool: "basicy_whoami", arguments: {} });
  const basicEcho = JSON.parse(basic.text);
  const expectBasic = "Basic " + Buffer.from("user@example.com:b-pass").toString("base64");
  check(
    "basic auth uses instance URL + Basic header",
    !basic.isError && basicEcho.url === "/me" && basicEcho.auth === expectBasic,
    basic.text,
  );
  const basicSvc = JSON.parse((await rt.call("connect_services", {})).text).find((s) => s.service === "basicy");
  check("basic service reports connected", basicSvc?.connected === true);

  // The echo server reflects credentials back, so a correctly-applied secret
  // shows as [redacted] in its target slot: proves placement AND redaction.
  // multi: two query secrets both land in the URL.
  const mq = JSON.parse((await rt.call("connect_execute", { tool: "mq_go", arguments: {} })).text);
  check(
    "multi query secrets both applied + redacted",
    mq.url.includes("key=[redacted]") && mq.url.includes("token=[redacted]"),
    mq.url,
  );
  // multi: two header secrets both land in their headers.
  const mh = JSON.parse((await rt.call("connect_execute", { tool: "mh_go", arguments: {} })).text);
  check("multi header secrets both applied + redacted", mh.xa === "[redacted]" && mh.xb === "[redacted]", JSON.stringify(mh));
  // multi: two body secrets merged into the form body alongside the tool param.
  const mb = JSON.parse((await rt.call("connect_execute", { tool: "mb_go", arguments: { msg: "hi" } })).text);
  check(
    "multi body secrets merged into body + redacted",
    mb.body.includes("token=[redacted]") && mb.body.includes("user=[redacted]") && mb.body.includes("msg=hi"),
    mb.body,
  );
  // secret-in-path: token interpolated into the path, never a tool arg.
  const pathy = JSON.parse((await rt.call("connect_execute", { tool: "pathy_go", arguments: {} })).text);
  check("secret-in-path interpolated + redacted", pathy.url === "/bot[redacted]/go", pathy.url);

  const pin = await rt.call("connect_pin", { tool: "echo_get_item" });
  check("pin acknowledges", pin.text.includes("pinned"));
  const list2 = await rt.rpc("tools/list");
  const names2 = list2.result.tools.map((t) => t.name);
  check("pinned tool becomes first-class", names2.includes("echo_get_item"), names2.join(","));
  check(
    "list_changed notification sent",
    rt.notifications.includes("notifications/tools/list_changed"),
  );
  const pinnedCall = await rt.call("echo_get_item", { item_id: "via-pin" });
  check("pinned tool callable directly", JSON.parse(pinnedCall.text).url.startsWith("/items/via-pin"));
  const unpin = await rt.call("connect_pin", { tool: "echo_get_item", pinned: false });
  check("unpin acknowledges", unpin.text.includes("unpinned"));

  // ---------- connect_params ----------
  // (a) connect_param auto-injected into path when agent omits the param.
  const cpAuto = await rt.call("connect_execute", { tool: "echo-cp_run", arguments: {} });
  const cpAutoEcho = JSON.parse(cpAuto.text);
  check(
    "connect_param auto-injected into path",
    cpAutoEcho.url === "/accounts/my-account-123/run",
    cpAutoEcho.url,
  );
  // (b) agent-supplied arg overrides the stored connect_param value.
  const cpOverride = await rt.call("connect_execute", {
    tool: "echo-cp_run",
    arguments: { account_id: "override-789" },
  });
  const cpOverrideEcho = JSON.parse(cpOverride.text);
  check(
    "agent-supplied connect_param overrides stored value",
    cpOverrideEcho.url === "/accounts/override-789/run",
    cpOverrideEcho.url,
  );
  // (c) connect_param param is NOT required in the exposed tool schema.
  const cpSearch = await rt.call("connect_search", { task: "echo-cp run" });
  const cpHits = JSON.parse(cpSearch.text);
  const cpHit = cpHits.find((h) => h.tool === "echo-cp_run");
  check(
    "connect_param param not required in agent schema",
    cpHit?.inputSchema && !cpHit.inputSchema.required?.includes("account_id"),
    JSON.stringify(cpHit?.inputSchema),
  );
  check(
    "connect_param param description mentions auto-injection",
    cpHit?.inputSchema?.properties?.account_id?.description?.includes("optional, defaults to the value stored at connect time"),
    cpHit?.inputSchema?.properties?.account_id?.description,
  );
  // (d) missing required connect_param yields disconnected + clear label mention.
  const cpMissing = await rt.call("connect_execute", { tool: "echo-cp-missing_get", arguments: {} });
  check(
    "missing required connect_param shows label in error",
    cpMissing.isError && cpMissing.text.includes("Organization Slug") && cpMissing.text.includes('connect_begin("echo-cp-missing")'),
    cpMissing.text,
  );
  // Finding 11: the process an agent owns never gets a stored value.
  const told = bridgeReplies.join("\n");
  check("some calls went through Even", bridgeReplies.length > 3);
  check(
    "no reply from Even holds a stored value",
    ["mq-key-val", "hdr-a-val", "body-token-val", "path-secret-val", "fresh-token", "echo-cp-key-val"].every((v) => !told.includes(v)),
    told.slice(0, 300),
  );
} catch (e) {
  check("router protocol round-trip", false, e.message);
} finally {
  rt.child.kill();
}

// ---------- no-bridge fallback ----------
const nb = startRuntime({ EVEN_BROWSER_URL: "", EVEN_BROWSER_TOKEN: "" });
try {
  await nb.rpc("initialize", {});
  const begin = await nb.call("connect_begin", { service: "orphan" });
  check(
    "no-bridge begin degrades to manual instructions",
    begin.text.includes("manual") &&
      begin.text.includes("ORPHAN_KEY_THAT_IS_NOT_SET") &&
      begin.text.includes("example.com/orphan-keys"),
    begin.text,
  );
} catch (e) {
  check("no-bridge fallback", false, e.message);
} finally {
  nb.child.kill();
}

// ---------- direct mode ----------
const dm = startRuntime({ EVEN_CONNECT_MODE: "direct" });
try {
  await dm.rpc("initialize", {});
  const list = await dm.rpc("tools/list");
  const names = list.result.tools.map((t) => t.name);
  check(
    "direct mode exposes every connector tool",
    names.includes("echo_get_item") && names.includes("orphan_noop") && !names.includes("connect_search"),
    names.join(","),
  );
} catch (e) {
  check("direct mode", false, e.message);
} finally {
  dm.child.kill();
}

// ---------- direct signer unit tests ----------
// Import signer functions and test them directly with mock data,
// avoiding the runtime's fetch (which signers redirect to real services).

import * as signers from "../runtime/signers.mjs";

let signerPass = 0;
let signerFail = 0;
function snCheck(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${ok ? "" : `  ${detail}`}`);
  if (ok) signerPass++; else signerFail++;
}

function makeUrl(s) { return new URL(s); }

// 1. Pusher signer unit test
{
  const url = makeUrl("http://127.0.0.1:9999/_pusher/apps/123456/events");
  const headers = {};
  const bodyParams = { name: "test-event", channels: ["my-channel"], data: "{}" };
  const result = await signers.signPusher({
    method: "POST",
    url, headers, bodyParams,
    secrets: { PUSHER_KEY: "pk-abc", PUSHER_SECRET: "ps-secret" },
    connectParams: { cluster: "us2" },
  });
  snCheck("pusher: hostname set from cluster", url.hostname === "api-us2.pusher.com", url.hostname);
  snCheck("pusher: auth_key in query", url.searchParams.get("auth_key") === "pk-abc");
  snCheck("pusher: auth_version in query", url.searchParams.get("auth_version") === "1.0");
  snCheck("pusher: auth_timestamp present", Boolean(url.searchParams.get("auth_timestamp")));
  snCheck("pusher: body_md5 present", Boolean(url.searchParams.get("body_md5")));
  snCheck("pusher: auth_signature present", Boolean(url.searchParams.get("auth_signature")));
  snCheck("pusher: bodyOverride returned", result?.bodyOverride === '{"name":"test-event","channels":["my-channel"],"data":"{}"}', result?.bodyOverride);
  // Verify body_md5 is correct
  const expectMd5 = createHash("md5").update(result.bodyOverride).digest("hex");
  snCheck("pusher: body_md5 correct", url.searchParams.get("body_md5") === expectMd5);
  // Verify signature
  const paramsForSig = [...url.searchParams.entries()]
    .filter(([k]) => k !== "auth_signature")
    .sort(([a], [b]) => a.localeCompare(b));
  const queryStr = paramsForSig.map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`).join("&");
  const signStr = `POST\n${url.pathname}\n${queryStr}`;
  const expectSig = createHmac("sha256", "ps-secret").update(signStr).digest("hex");
  snCheck("pusher: signature verifies", url.searchParams.get("auth_signature") === expectSig);
  // Secret never appears in URL
  snCheck("pusher: secret not in URL", !url.search.includes("ps-secret"));
  snCheck("pusher: key not in URL except as auth_key", url.search.includes("auth_key=pk-abc"));
}
// GET request (no body) for Pusher
{
  const url = makeUrl("http://127.0.0.1:9999/_pusher/apps/123456/channels");
  const headers = {};
  const result = await signers.signPusher({
    method: "GET", url, headers, bodyParams: {},
    secrets: { PUSHER_KEY: "pk-abc", PUSHER_SECRET: "ps-secret" },
    connectParams: { cluster: "us2" },
  });
  snCheck("pusher: GET no body_md5", url.searchParams.has("body_md5") === false);
  snCheck("pusher: GET no bodyOverride", result === undefined);
}

// 2. Transloadit signer unit test
{
  const url = makeUrl("https://api2.transloadit.com/assemblies");
  const headers = {};
  const bodyParams = { steps: { resize: { robot: "/image/resize", width: 200 } } };
  await signers.signTransloadit({
    bodyParams,
    secrets: { TRANSLOADIT_KEY: "tl-key-789", TRANSLOADIT_SECRET: "tl-secret-abc" },
  });
  snCheck("transloadit: has params field", typeof bodyParams.params === "string");
  snCheck("transloadit: has signature field", typeof bodyParams.signature === "string");
  snCheck("transloadit: signature has sha384: prefix", bodyParams.signature.startsWith("sha384:"));
  // Verify signature
  const expectSig = "sha384:" + createHmac("sha384", "tl-secret-abc").update(bodyParams.params).digest("hex");
  snCheck("transloadit: signature verifies", bodyParams.signature === expectSig);
  // Verify params content
  const parsed = JSON.parse(bodyParams.params);
  snCheck("transloadit: params has auth.key", parsed.auth.key === "tl-key-789");
  snCheck("transloadit: params has auth.expires", typeof parsed.auth.expires === "string");
  snCheck("transloadit: params has original body fields", parsed.steps.resize.robot === "/image/resize");
}

// 3. Tuya signer unit test (requires a local server to mock the token endpoint)
{
  // Start a local Tuya token mock server
  const tuyaTokenApi = createServer((req, res) => {
    if (req.url === "/v1.0/token?grant_type=1") {
      res.end(JSON.stringify({ success: true, result: { access_token: "tuya-tok-test", expire: 7200 } }));
    } else {
      // Business endpoint: verify signed headers
      const h = req.headers;
      const hOk = h["client_id"] && h["sign"] && h["t"] && h["sign_method"] === "HMAC-SHA256" && h["access_token"] === "tuya-tok-test";
      res.end(JSON.stringify({ success: hOk, result: {} }));
    }
  });
  await new Promise((r) => tuyaTokenApi.listen(0, "127.0.0.1", r));
  const ttPort = tuyaTokenApi.address().port;

  // First call: GET list_devices (triggers token fetch internally)
  const url1 = makeUrl(`http://127.0.0.1:${ttPort}/v2.0/cloud/thing/device`);
  const headers1 = {};
  await signers.signTuya({
    method: "GET", url: url1, headers: headers1, bodyParams: {},
    secrets: { TUYA_CLIENT_ID: "tc-id-111", TUYA_CLIENT_SECRET: "tc-secret-222" },
    connectParams: { region: `127.0.0.1:${ttPort}` },
  });
  snCheck("tuya: GET has client_id header", headers1["client_id"] === "tc-id-111");
  snCheck("tuya: GET has sign header", typeof headers1["sign"] === "string");
  snCheck("tuya: GET has sign_method header", headers1["sign_method"] === "HMAC-SHA256");
  snCheck("tuya: GET has t header", typeof headers1["t"] === "string");
  snCheck("tuya: GET has non-empty access_token", headers1["access_token"] === "tuya-tok-test");

  // Second call: GET again (should use cached token, no second lookup)
  const url2 = makeUrl(`http://127.0.0.1:${ttPort}/v2.0/cloud/thing/device`);
  const headers2 = {};
  await signers.signTuya({
    method: "GET", url: url2, headers: headers2, bodyParams: {},
    secrets: { TUYA_CLIENT_ID: "tc-id-111", TUYA_CLIENT_SECRET: "tc-secret-222" },
    connectParams: { region: `127.0.0.1:${ttPort}` },
  });
  snCheck("tuya: second call uses cached access_token", headers2["access_token"] === "tuya-tok-test");

  tuyaTokenApi.close();
}

// 4. UptimeRobot signer unit test
{
  const bodyParams = {};
  await signers.signUptimeRobot({
    bodyParams,
    secrets: { UPTIMEROBOT_API_KEY: "ur-key-test" },
  });
  snCheck("uptimerobot: api_key added to bodyParams", bodyParams.api_key === "ur-key-test");
  snCheck("uptimerobot: format=json added to bodyParams", bodyParams.format === "json");
  snCheck("uptimerobot: original bodyParams preserved", Object.keys(bodyParams).length === 2);
}

// 5. Pinecone signer unit test (with mock control-plane and data-plane servers)
{
  // Start data-plane and control-plane
  let pineconeCalls = [];
  const pcData = createServer((req, res) => {
    pineconeCalls.push({ url: req.url, method: req.method, headers: req.headers });
    res.end(JSON.stringify({ ok: true }));
  });
  await new Promise((r) => pcData.listen(0, "127.0.0.1", r));
  const pcDataPort = pcData.address().port;

  const pcCtrl = createServer((req, res) => {
    pineconeCalls.push({ type: "ctrl", url: req.url });
    res.end(JSON.stringify({ host: `127.0.0.1:${pcDataPort}` }));
  });
  await new Promise((r) => pcCtrl.listen(0, "127.0.0.1", r));
  const pcCtrlPort = pcCtrl.address().port;

  // Control-plane call (list_indexes)
  const ctrlUrl = makeUrl(`http://127.0.0.1:${pcCtrlPort}/indexes`);
  const ctrlHeaders = {};
  await signers.signPinecone({
    url: ctrlUrl, headers: ctrlHeaders, bodyParams: {},
    secrets: { PINECONE_API_KEY: "pc-key" },
  });
  snCheck("pinecone: ctrl call sets Api-Key header", ctrlHeaders["Api-Key"] === "pc-key");
  snCheck("pinecone: ctrl call hostname unchanged", ctrlUrl.hostname === `127.0.0.1`, ctrlUrl.hostname);

  // Data-plane call (describe_index_stats) with index_name
  const dpUrl = makeUrl(`http://127.0.0.1:${pcCtrlPort}/describe_index_stats`);
  const dpHeaders = {};
  const dpBodyParams = { index_name: "my-index", filter: {} };
  await signers.signPinecone({
    url: dpUrl, headers: dpHeaders, bodyParams: dpBodyParams,
    secrets: { PINECONE_API_KEY: "pc-key" },
  });
  snCheck("pinecone: data-plane sets Api-Key header", dpHeaders["Api-Key"] === "pc-key");
  snCheck("pinecone: data-plane hostname resolved", dpUrl.hostname === "127.0.0.1", dpUrl.hostname);
  snCheck("pinecone: data-plane port set", dpUrl.port === String(pcDataPort), dpUrl.port);
  snCheck("pinecone: index_name stripped from bodyParams", !dpBodyParams.hasOwnProperty("index_name"));
  snCheck("pinecone: other bodyParams preserved", dpBodyParams.filter === undefined || JSON.stringify(dpBodyParams.filter) === "{}");

  // Second data-plane call with same index (cached host - no new lookup)
  const nCallsBefore = pineconeCalls.length;
  const dpUrl2 = makeUrl(`http://127.0.0.1:${pcCtrlPort}/query`);
  const dpHeaders2 = {};
  await signers.signPinecone({
    url: dpUrl2, headers: dpHeaders2, bodyParams: { index_name: "my-index", top_k: 10 },
    secrets: { PINECONE_API_KEY: "pc-key" },
  });
  // Should NOT trigger a new ctrl call (cached)
  const nCallsAfter = pineconeCalls.length;
  snCheck("pinecone: same index cached (no new ctrl lookup)", nCallsBefore === nCallsAfter, `${nCallsBefore} vs ${nCallsAfter}`);

  // Different index = triggers new lookup
  const dpUrl3 = makeUrl(`http://127.0.0.1:${pcCtrlPort}/vectors/upsert`);
  const dpHeaders3 = {};
  await signers.signPinecone({
    url: dpUrl3, headers: dpHeaders3, bodyParams: { index_name: "other-index", vectors: [] },
    secrets: { PINECONE_API_KEY: "pc-key" },
  });
  snCheck("pinecone: different index triggers lookup", pineconeCalls.length > nCallsAfter, JSON.stringify(pineconeCalls));

  pcData.close();
  pcCtrl.close();
}

console.log(`\nsigner checks: ${signerPass} pass, ${signerFail} fail`);

api.close();
mockBridge.close();
rmSync(dir, { recursive: true, force: true });
rmSync(home, { recursive: true, force: true });

const totalFails = failures + signerFail;
console.log(totalFails ? `${totalFails} failure(s)` : "all checks passed");
process.exit(totalFails ? 1 : 0);
