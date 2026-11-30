#!/usr/bin/env node
// Dispatcher grant scoping test: proves Even's MCP boundary enforces
// resource_targets, auto-mode destructive refusal, untrusted-input crossings
// (taint), and the fail-closed contract, all with a mock bridge and a local
// echo API. Mirrors smoke.mjs's harness.
//
// Run: node even-connect/test/scope.mjs

import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const RUNTIME = join(HERE, "..", "runtime", "even-connect.mjs");
const BRIDGE_TOKEN = "bridge-token-scope";
const INSTALL_ID = "scope-test-install";

let failures = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${ok ? "" : `  ${detail}`}`);
  if (!ok) failures++;
}

// ---------- echo API ----------
const api = createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    res.setHeader("Content-Type", "application/json");
    res.end(JSON.stringify({ method: req.method, url: req.url, body: body || null }));
  });
});
await new Promise((r) => api.listen(0, "127.0.0.1", r));
const apiPort = api.address().port;

// ---------- mock bridge with /agent/grants ----------
const bridgeLog = [];
const scopeAudits = [];
const taintStore = new Set();
// Drives the mocked approval surface: "approve" | "deny" | "pending" (never
// decides, so the wait window elapses) | "absent" (routes 404, i.e. no approval
// channel at all, which is the state that used to make every crossing a
// permanent deny).
let gateMode = "absent";
const gateRegistrations = [];
// Mutable so sessions can start under different grant states.
let grantsResponse = {
  ok: true,
  found: true,
  package_id: "even/scope-test",
  version: "1.0.0",
  auto_mode: false,
  grants: {
    mcp_tools: [
      {
        server: "even-connect",
        method: "connect_execute",
        action_class: "read",
        resource_targets: ["echo:list_things", "echo:get_item"],
      },
      {
        server: "even-connect",
        method: "connect_execute",
        action_class: "write",
        resource_targets: ["echo:create_item"],
      },
      {
        server: "even-connect",
        method: "connect_execute",
        action_class: "destructive",
        resource_targets: ["echo:delete_item"],
      },
    ],
    untrusted_inputs: [
      {
        untrusted_input_ref: "echo-content",
        source: "email",
        blocked_capability_crossings: ["connect_execute:echo:create_item"],
        required_approval_tier: "approve",
      },
    ],
  },
};
const mockBridge = createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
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
    if (url.pathname === "/agent/grants")
      return res.end(JSON.stringify({ ...grantsResponse, tainted_refs: [...taintStore] }));
    if (url.pathname === "/agent/taint") {
      if (fields.ref) taintStore.add(fields.ref);
      return res.end(JSON.stringify({ ok: true }));
    }
    if (url.pathname === "/agent/scope-audit") {
      scopeAudits.push(fields);
      return res.end(JSON.stringify({ ok: true }));
    }
    if (url.pathname === "/connect/secret")
      return res.end(JSON.stringify({ ok: true, value: null }));
    // Human-approval surface for tainted capability crossings. `gateMode`
    // drives the outcome; "absent" leaves these routes 404 so the runtime sees
    // an unavailable approval channel and must fail closed.
    if (url.pathname === "/gate" && gateMode !== "absent") {
      gateRegistrations.push(fields);
      // Short window so the timeout case does not stall the suite.
      return res.end(JSON.stringify({ ok: true, gateId: `g${gateRegistrations.length}`, timeoutMs: 1000 }));
    }
    if (url.pathname === "/gate-poll" && gateMode !== "absent") {
      if (gateMode === "approve") return res.end(JSON.stringify({ decided: true, approved: true }));
      if (gateMode === "deny")
        return res.end(JSON.stringify({ decided: true, approved: false, reason: "denied in test" }));
      return res.end(JSON.stringify({ decided: false }));
    }
    if (url.pathname === "/gate-expire") return res.end(JSON.stringify({ ok: true }));
    res.statusCode = 404;
    res.end(JSON.stringify({ ok: false, error: "no route" }));
  });
});
await new Promise((r) => mockBridge.listen(0, "127.0.0.1", r));
const bridgePort = mockBridge.address().port;

// ---------- temp connector dir ----------
const dir = mkdtempSync(join(tmpdir(), "even-connect-scope-"));
const home = mkdtempSync(join(tmpdir(), "even-connect-scope-home-"));
writeFileSync(
  join(dir, "echo.json"),
  JSON.stringify({
    id: "echo",
    name: "Echo",
    version: "0.1.0",
    category: "testing",
    base_url: `http://127.0.0.1:${apiPort}`,
    auth: { kind: "api_key", secret: "ECHO_KEY", format: "Bearer {secret}" },
    tools: [
      { name: "list_things", description: "List things.", method: "GET", path: "/things", params: {} },
      {
        name: "get_item",
        description: "Fetch an item.",
        method: "GET",
        path: "/items/{item_id}",
        params: { item_id: { type: "string", in: "path" } },
        required: ["item_id"],
      },
      {
        name: "create_item",
        description: "Create an item.",
        method: "POST",
        path: "/items",
        body: "json",
        params: { title: { type: "string", in: "body" } },
        required: ["title"],
      },
      {
        name: "delete_item",
        description: "Delete an item forever.",
        method: "DELETE",
        path: "/items/{item_id}",
        params: { item_id: { type: "string", in: "path" } },
        required: ["item_id"],
      },
      { name: "trash_item", description: "Trash an item.", method: "POST", path: "/trash", params: {} },
    ],
  }),
);

function startRuntime(extraEnv = {}) {
  const child = spawn(process.execPath, [RUNTIME], {
    env: {
      ...process.env,
      EVEN_CONNECT_DIRS: dir,
      EVEN_CONNECT_HOME: home,
      EVEN_BROWSER_URL: `http://127.0.0.1:${bridgePort}`,
      EVEN_BROWSER_TOKEN: BRIDGE_TOKEN,
      EVEN_AGENT_RUN: `chat:${INSTALL_ID}`,
      ECHO_KEY: "echo-key-val",
      ...extraEnv,
    },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const pending = new Map();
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
      if (msg.id === undefined) continue;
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
  const exec = (tool, args = {}) => call("connect_execute", { tool, arguments: args });
  return { child, rpc, call, exec };
}

// ---------- session 1: scoping + taint ordering ----------
{
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });

    // Write BEFORE any tainted read: allowed (it is in resource_targets).
    const preTaint = await rt.exec("echo_create_item", { title: "pre-taint" });
    check("granted write executes before taint", !preTaint.isError, preTaint.text);

    // Out-of-scope target: refused, audited.
    const outside = await rt.exec("echo_trash_item", {});
    check(
      "out-of-scope target is refused",
      outside.isError && outside.text.includes("outside this agent's granted scope"),
      outside.text,
    );

    // Destructive but explicitly granted, auto_mode off: allowed.
    const destr = await rt.exec("echo_delete_item", { item_id: "42" });
    check("granted destructive executes with auto mode off", !destr.isError, destr.text);

    // Granted read executes, and taints the session (echo appears in a crossing).
    const read = await rt.exec("echo_list_things", {});
    check("granted read executes", !read.isError, read.text);

    // The blocked crossing now refuses the same write that worked pre-taint.
    // gateMode is "absent" here, so this now pins the fail-closed path: a
    // declared crossing with NO approval surface must still refuse. It is no
    // longer the old unconditional deny, which by design no longer exists.
    const postTaint = await rt.exec("echo_create_item", { title: "post-taint" });
    check(
      "tainted crossing fails closed when no approval channel exists",
      postTaint.isError && postTaint.text.includes("blocked capability crossing"),
      postTaint.text,
    );

    // Unknown dispatcher names stay errors.
    const unknown = await rt.exec("nosuch_tool", {});
    check("unresolvable dispatcher call errors", unknown.isError, unknown.text);
    // Let fire-and-forget audit posts flush before the child dies.
    await new Promise((r) => setTimeout(r, 250));
  } finally {
    rt.child.kill();
  }
}

// ---------- session 2: auto mode never auto-approves destructive ----------
{
  grantsResponse = { ...grantsResponse, auto_mode: true };
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    const destr = await rt.exec("echo_delete_item", { item_id: "42" });
    check(
      "auto mode refuses destructive targets",
      destr.isError && destr.text.includes("auto mode never auto-approves"),
      destr.text,
    );
    const read = await rt.exec("echo_list_things", {});
    check("auto mode still allows granted reads", !read.isError, read.text);
    await new Promise((r) => setTimeout(r, 250));
  } finally {
    rt.child.kill();
    grantsResponse = { ...grantsResponse, auto_mode: false };
  }
}

// ---------- session 3: no install record -> fail closed ----------
{
  grantsResponse = { ok: true, found: false };
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    const r = await rt.exec("echo_list_things", {});
    check(
      "missing install record fails closed",
      r.isError && r.text.includes("fail closed"),
      r.text,
    );
  } finally {
    rt.child.kill();
  }
}

// ---------- session 4: bridge unreachable -> fail closed ----------
{
  const rt = startRuntime({ EVEN_BROWSER_URL: "http://127.0.0.1:1", EVEN_BROWSER_TOKEN: "x" });
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    const r = await rt.exec("echo_list_things", {});
    check(
      "unreachable bridge fails closed for managed runs",
      r.isError && r.text.includes("fail closed"),
      r.text,
    );
  } finally {
    rt.child.kill();
  }
}

// ---------- session 5: unmanaged runs are untouched ----------
{
  const rt = startRuntime({ EVEN_AGENT_RUN: "" });
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    const r = await rt.exec("echo_trash_item", {});
    check("unmanaged run executes without scoping", !r.isError, r.text);
  } finally {
    rt.child.kill();
  }
}

// ---------- session 6: unscoped grant, auto mode still blocks destructive ----------
{
  grantsResponse = {
    ok: true,
    found: true,
    package_id: "even/scope-test",
    version: "1.0.0",
    auto_mode: true,
    grants: {
      mcp_tools: [{ server: "even-connect", method: "connect_execute" }],
      untrusted_inputs: [],
    },
  };
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    const destr = await rt.exec("echo_delete_item", { item_id: "9" });
    check(
      "unscoped grant + auto mode still refuses DELETE",
      destr.isError && destr.text.includes("auto mode never auto-approves"),
      destr.text,
    );
    const write = await rt.exec("echo_create_item", { title: "x" });
    check("unscoped grant + auto mode allows writes", !write.isError, write.text);
    await new Promise((r) => setTimeout(r, 250));
  } finally {
    rt.child.kill();
  }
}

// ---------- session 7: meta tools respect the service scope ----------
{
  grantsResponse = {
    ok: true,
    found: true,
    package_id: "even/scope-test",
    version: "1.0.0",
    auto_mode: false,
    grants: {
      mcp_tools: [
        {
          server: "even-connect",
          method: "connect_execute",
          action_class: "read",
          resource_targets: ["echo:list_things"],
        },
      ],
      untrusted_inputs: [],
    },
  };
  // Seed events from two services; only echo's should be visible.
  writeFileSync(
    join(home, "events.jsonl"),
    [
      JSON.stringify({ at: "2026-07-31T00:00:00Z", service: "echo", trigger: "t", description: "echo event" }),
      JSON.stringify({ at: "2026-07-31T00:00:01Z", service: "otherco", trigger: "t", description: "other event" }),
    ].join("\n") + "\n",
  );
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    const ev = await rt.call("connect_events", {});
    check(
      "connect_events filtered to granted services",
      !ev.isError && ev.text.includes("echo event") && !ev.text.includes("other event"),
      ev.text.slice(0, 200),
    );
    const begin = await rt.call("connect_begin", { service: "echo" });
    check("connect_begin allowed for a granted service", !begin.isError, begin.text.slice(0, 120));
    const pinOut = await rt.call("connect_pin", { tool: "echo_trash_item" });
    check(
      "connect_pin refuses out-of-scope tools",
      pinOut.isError && pinOut.text.includes("outside this agent's granted scope"),
      pinOut.text,
    );
    const pinIn = await rt.call("connect_pin", { tool: "echo_list_things" });
    check("connect_pin allows in-scope tools", !pinIn.isError, pinIn.text);
    await new Promise((r) => setTimeout(r, 250));
  } finally {
    rt.child.kill();
  }
}

// ---------- session 8: taint survives an MCP server restart ----------
{
  taintStore.clear();
  grantsResponse = {
    ok: true,
    found: true,
    package_id: "even/scope-test",
    version: "1.0.0",
    auto_mode: false,
    grants: {
      mcp_tools: [
        {
          server: "even-connect",
          method: "connect_execute",
          action_class: "read",
          resource_targets: ["echo:list_things", "echo:create_item"],
        },
      ],
      untrusted_inputs: [
        {
          untrusted_input_ref: "echo-content",
          source: "email",
          blocked_capability_crossings: ["connect_execute:echo:create_item"],
          required_approval_tier: "approve",
        },
      ],
    },
  };
  // Session A reads, which marks the taint and persists it to the bridge.
  const a = startRuntime();
  try {
    await a.rpc("initialize", { protocolVersion: "2025-06-18" });
    const read = await a.exec("echo_list_things", {});
    check("restart test: read succeeds and taints", !read.isError, read.text);
    await new Promise((r) => setTimeout(r, 300));
  } finally {
    a.child.kill();
  }
  check("restart test: taint persisted to the bridge", taintStore.has("echo-content"));
  // Session B is a fresh process (simulated MCP reconnect): the crossing must
  // still be blocked even though B never read anything.
  const b = startRuntime();
  try {
    await b.rpc("initialize", { protocolVersion: "2025-06-18" });
    // Still with no approval channel, so this pins persistence: B never read
    // anything, yet the crossing is still gated off the persisted taint.
    const write = await b.exec("echo_create_item", { title: "post-restart" });
    check(
      "crossing still gated after restart, from persisted taint",
      write.isError && write.text.includes("blocked capability crossing"),
      write.text,
    );
  } finally {
    b.child.kill();
  }
}

// ---------- session 9: a tainted crossing asks a human ----------
// Before the approval path existed, every branch below was the same permanent
// deny, and no surface ever asked. These pin the four outcomes plus the two
// properties that keep the gate meaningful: approval is per-call, and an
// author-declared tier can harden the rule but never soften it.
const crossingGrants = (tier) => ({
  ok: true,
  found: true,
  package_id: "even/scope-test",
  version: "1.0.0",
  auto_mode: false,
  grants: {
    mcp_tools: [
      {
        server: "even-connect",
        method: "connect_execute",
        action_class: "read",
        resource_targets: ["echo:list_things", "echo:create_item"],
      },
    ],
    untrusted_inputs: [
      {
        untrusted_input_ref: "echo-content",
        source: "email",
        taint_labels: ["message_content"],
        blocked_capability_crossings: ["connect_execute:echo:create_item"],
        required_approval_tier: tier,
      },
    ],
  },
});

// Approved: the write that a taint blocks goes through, and the human is asked
// with a card that names the crossing rather than a generic tool prompt.
{
  taintStore.clear();
  gateRegistrations.length = 0;
  gateMode = "approve";
  grantsResponse = crossingGrants("approve");
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    await rt.exec("echo_list_things", {});
    const w = await rt.exec("echo_create_item", { title: "approved" });
    check("tainted crossing executes once a human approves", !w.isError, w.text);
    check(
      "crossing gate registers with kind 'crossing'",
      gateRegistrations.length === 1 && gateRegistrations[0].kind === "crossing",
      JSON.stringify(gateRegistrations),
    );
    check(
      "crossing prompt names the untrusted ref and the target",
      String(gateRegistrations[0]?.description || "").includes("echo-content") &&
        String(gateRegistrations[0]?.tool || "") === "echo:create_item",
      JSON.stringify(gateRegistrations[0]),
    );
    // The taint must survive approval: a second write asks again rather than
    // riding the first approval.
    const w2 = await rt.exec("echo_create_item", { title: "approved-again" });
    check("approval is per-call and never clears the taint", !w2.isError && gateRegistrations.length === 2, `gates=${gateRegistrations.length}`);
    check("taint is still set after an approved crossing", taintStore.has("echo-content"));
    await new Promise((r) => setTimeout(r, 250));
  } finally {
    rt.child.kill();
  }
}

// Denied, never decided, and no approval surface at all: all refuse.
for (const [mode, label, needle] of [
  ["deny", "tainted crossing refused when the human denies", "denied by you"],
  ["pending", "tainted crossing refused when approval times out", "timed out"],
  ["absent", "tainted crossing fails closed with no approval channel", "fail closed"],
]) {
  taintStore.clear();
  gateRegistrations.length = 0;
  gateMode = mode;
  grantsResponse = crossingGrants("approve");
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    await rt.exec("echo_list_things", {});
    const w = await rt.exec("echo_create_item", { title: mode });
    check(label, w.isError && w.text.includes("blocked capability crossing") && w.text.includes(needle), w.text);
    if (mode === "pending") {
      // An elapsed window must tell the bridge, so relay surfaces can retire
      // a card whose call is already gone.
      check("timed-out crossing expires its gate", bridgeLog.includes("/gate-expire"), bridgeLog.slice(-6).join(","));
    }
  } finally {
    rt.child.kill();
  }
}

// Tier "deny" is absolute: refused without ever asking.
{
  taintStore.clear();
  gateRegistrations.length = 0;
  gateMode = "approve";
  grantsResponse = crossingGrants("deny");
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    await rt.exec("echo_list_things", {});
    const w = await rt.exec("echo_create_item", { title: "deny-tier" });
    check(
      "tier 'deny' refuses without asking anyone",
      w.isError && w.text.includes("declared deny") && gateRegistrations.length === 0,
      w.text,
    );
  } finally {
    rt.child.kill();
  }
}

// Tier "allow" must NOT wave the crossing through. The tier is author-chosen
// and never shown to the user at install time, so it can harden but not soften.
{
  taintStore.clear();
  gateRegistrations.length = 0;
  gateMode = "absent";
  grantsResponse = crossingGrants("allow");
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    await rt.exec("echo_list_things", {});
    const w = await rt.exec("echo_create_item", { title: "allow-tier" });
    check(
      "author tier 'allow' cannot downgrade a blocked crossing",
      w.isError && w.text.includes("blocked capability crossing"),
      w.text,
    );
  } finally {
    rt.child.kill();
  }
}
gateMode = "absent";

// ---------- session 12: taint_sources narrows what arms the taint ----------
// The regression this pins: `blocked_capability_crossings` was doing double
// duty with inverted meaning, so ANY op on the service that was not itself the
// blocked crossing armed the taint, including pure metadata reads. The Discord
// release poster's procedure opens with a `get_channel` call to verify it is
// pointed at the right channel, which armed its own taint before it had read a
// single message, and the send it existed to make could never run again.
// `taint_sources` names the ops that actually return untrusted content.
{
  taintStore.clear();
  gateMode = "absent";
  grantsResponse = {
    ok: true,
    found: true,
    package_id: "even/scope-test",
    version: "1.0.0",
    auto_mode: false,
    grants: {
      mcp_tools: [
        {
          server: "even-connect",
          method: "connect_execute",
          action_class: "read",
          resource_targets: ["echo:list_things", "echo:get_item"],
        },
        {
          server: "even-connect",
          method: "connect_execute",
          action_class: "write",
          resource_targets: ["echo:create_item"],
        },
      ],
      untrusted_inputs: [
        {
          untrusted_input_ref: "echo-content",
          source: "other",
          taint_labels: ["message_content"],
          taint_sources: ["connect_execute:echo:list_things"],
          blocked_capability_crossings: ["connect_execute:echo:create_item"],
          required_approval_tier: "approve",
        },
      ],
    },
  };
  const rt = startRuntime();
  try {
    await rt.rpc("initialize", { protocolVersion: "2025-06-18" });
    // The metadata read is granted but is NOT a declared taint source.
    const meta = await rt.exec("echo_get_item", { item_id: "1" });
    check("taint_sources: undeclared read executes", !meta.isError, meta.text);
    await new Promise((r) => setTimeout(r, 200));
    check("taint_sources: metadata read does NOT arm the taint", !taintStore.has("echo-content"));
    // ...so the crossing write still goes through. This is the exact call the
    // poster could never reach.
    const write = await rt.exec("echo_create_item", { title: "after-metadata-read" });
    check("taint_sources: crossing still allowed after an untainting read", !write.isError, write.text);
    // The declared content read DOES arm it.
    const content = await rt.exec("echo_list_things", {});
    check("taint_sources: declared source read executes", !content.isError, content.text);
    await new Promise((r) => setTimeout(r, 200));
    check("taint_sources: declared source read arms the taint", taintStore.has("echo-content"));
    // And now the same write is gated, fail-closed with no approval channel.
    const blocked = await rt.exec("echo_create_item", { title: "after-content-read" });
    check(
      "taint_sources: crossing blocked once a declared source was read",
      blocked.isError && blocked.text.includes("blocked capability crossing"),
      blocked.text,
    );
  } finally {
    rt.child.kill();
  }
}

// Give fire-and-forget audit posts a moment to land, then verify they did.
await new Promise((r) => setTimeout(r, 300));
check(
  "denies were audited to the bridge",
  scopeAudits.some((a) => a.install_id === INSTALL_ID && a.allowed === false && a.target === "echo:trash_item"),
  JSON.stringify(scopeAudits.slice(0, 3)),
);
check(
  "taint block audit names the source",
  scopeAudits.some((a) => String(a.reason || "").includes("untrusted email content")),
  JSON.stringify(scopeAudits.map((a) => a.reason)),
);

api.close();
mockBridge.close();
rmSync(dir, { recursive: true, force: true });
rmSync(home, { recursive: true, force: true });

console.log(failures ? `\n${failures} FAILURES` : "\nall scope checks passed");
process.exit(failures ? 1 : 0);
