#!/usr/bin/env node
// even-connect accounts test: several connected accounts of one service, and
// secrets read through the bridge (the OS keychain lives behind it).
//
// Covers: two accounts of one service resolve to their own credentials,
// selection by id and by label, omitted account = the default, the default
// moving, a pre-accounts service as its implied main account, secrets.json
// read only while it exists, disconnecting one account leaving the other,
// OAuth refresh per account through the bridge, the injected `account`
// argument on first-class tools (and `even_account` when a tool already has
// an `account` param), account listings in connect_status/connect_services,
// and the "open Even" error when the bridge is unreachable.
//
// Run: node even-connect/test/accounts.mjs

import { createServer } from "node:http";
import { broker } from "./engine.mjs";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const RUNTIME = join(HERE, "..", "runtime", "even-connect.mjs");
const BRIDGE_TOKEN = "bridge-token-acct";

let failures = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${ok ? "" : `  ${detail}`}`);
  if (!ok) failures++;
}

// ---------- echo API ----------
const api = createServer((req, res) => {
  res.setHeader("Content-Type", "application/json");
  const auth = req.headers.authorization || null;
  if (req.url.startsWith("/oauth")) {
    if (!String(auth).startsWith("Bearer fresh-")) {
      res.statusCode = 401;
      return res.end(JSON.stringify({ error: "token expired" }));
    }
  }
  // Reversed so the runtime's redaction of credential values leaves it readable.
  res.end(JSON.stringify({ url: req.url, auth: auth && [...auth].reverse().join("") }));
});
await new Promise((r) => api.listen(0, "127.0.0.1", r));
const apiPort = api.address().port;

// ---------- mock bridge: a keychain keyed like Even's (NAME, NAME::<id>) ----------
const stored = (name, account) => (!account || account === "main" ? name : `${name}::${account}`);
const vault = {
  ECHO_KEY: "key-personal",
  "ECHO_KEY::a2": "key-work",
  OAUTHY_TOKEN: "stale-main",
  "OAUTHY_TOKEN::a2": "stale-a2",
  LEGACY_KEY: "key-legacy",
  RZ_KEY: "key-rz",
};
const refreshes = [];
const asks = [];
const mockBridge = createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", async () => {
    res.setHeader("Content-Type", "application/json");
    if (req.headers["x-even-token"] !== BRIDGE_TOKEN) {
      res.statusCode = 403;
      return res.end(JSON.stringify({ ok: false, error: "bad token" }));
    }
    const f = JSON.parse(body || "{}");
    const path = new URL(req.url, "http://x").pathname;
    const brokered = await broker(path, f, {
      dir,
      home,
      vault: (name, account) => vault[stored(name, account)],
      refresh: (service, account) => {
        refreshes.push(`${service}|${account}`);
        vault[stored("OAUTHY_TOKEN", account)] = `fresh-${account}`;
      },
    });
    if (brokered) {
      asks.push(`${path}|${f.service}|${f.account}`);
      return res.end(JSON.stringify(brokered));
    }
    if (path === "/connect/begin") return res.end(JSON.stringify({ ok: true, handle: "h-1", echo: f }));
    if (path === "/connect/status") return res.end(JSON.stringify({ ok: true, state: "verified", service: "echo", account: "a2" }));
    res.statusCode = 404;
    res.end(JSON.stringify({ ok: false, error: "no route" }));
  });
});
await new Promise((r) => mockBridge.listen(0, "127.0.0.1", r));
const bridgePort = mockBridge.address().port;
let begins = [];
mockBridge.on("request", (req) => {
  if (req.url === "/connect/begin") {
    let b = "";
    req.on("data", (c) => (b += c));
    req.on("end", () => begins.push(JSON.parse(b || "{}")));
  }
});

// ---------- connectors + home ----------
const dir = mkdtempSync(join(tmpdir(), "even-connect-acct-"));
const home = mkdtempSync(join(tmpdir(), "even-connect-acct-home-"));
const base = `http://127.0.0.1:${apiPort}`;
const manifest = (id, secret, extra = {}) => ({
  id,
  name: id[0].toUpperCase() + id.slice(1),
  version: "0.1.0",
  base_url: base,
  auth: { kind: "api_key", secret, format: "Bearer {secret}" },
  tools: [{ name: "whoami", description: "Echo the credential back.", method: "GET", path: "/whoami", params: {} }],
  ...extra,
});
writeFileSync(join(dir, "echo.json"), JSON.stringify(manifest("echo", "ECHO_KEY")));
writeFileSync(join(dir, "legacy.json"), JSON.stringify(manifest("legacy", "LEGACY_KEY")));
writeFileSync(
  join(dir, "oauthy.json"),
  JSON.stringify(
    manifest("oauthy", "OAUTHY_TOKEN", {
      auth: { kind: "oauth2", secret: "OAUTHY_TOKEN", format: "Bearer {secret}" },
      tools: [{ name: "read", description: "Read behind OAuth.", method: "GET", path: "/oauth", params: {} }],
    }),
  ),
);
writeFileSync(
  join(dir, "rz.json"),
  JSON.stringify(
    manifest("rz", "RZ_KEY", {
      tools: [
        {
          name: "transfer",
          description: "A tool with its own account param.",
          method: "GET",
          path: "/transfer",
          params: { account: { type: "string", in: "query", description: "Destination account." } },
        },
      ],
    }),
  ),
);

const accountsFile = (echoDefault, withWork = true) => ({
  version: 1,
  services: {
    echo: {
      default: echoDefault,
      accounts: [
        { id: "main", label: "Personal", created_at: 1 },
        ...(withWork ? [{ id: "a2", label: "Work", created_at: 2 }] : []),
        { id: "a3", label: "Side project", created_at: 3 },
      ],
    },
    oauthy: {
      default: "main",
      accounts: [
        { id: "main", label: "me@home.com", created_at: 1 },
        { id: "a2", label: "me@work.com", created_at: 2 },
      ],
    },
  },
});
writeFileSync(join(home, "accounts.json"), JSON.stringify(accountsFile("a2")));
// a3 lives only in secrets.json: the pre-migration window.
writeFileSync(join(home, "secrets.json"), JSON.stringify({ "ECHO_KEY::a3": "key-side" }));

// ---------- child driver ----------
function startRuntime(extraEnv = {}) {
  const child = spawn(process.execPath, [RUNTIME], {
    env: {
      ...process.env,
      EVEN_CONNECT_DIRS: dir,
      EVEN_CONNECT_HOME: home,
      EVEN_CONNECT_TRIGGERS: "0",
      EVEN_BROWSER_URL: `http://127.0.0.1:${bridgePort}`,
      EVEN_BROWSER_TOKEN: BRIDGE_TOKEN,
      EVEN_AGENT_RUN: "",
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
      const resolve = msg.id !== undefined && pending.get(msg.id);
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
  return { child, rpc, call };
}
const authOf = (r) => {
  try {
    return [...JSON.parse(r.text).auth].reverse().join("");
  } catch {
    return r.text;
  }
};

// ---------- router mode ----------
const rt = startRuntime();
try {
  await rt.rpc("initialize", {});
  const exec = (tool, account) =>
    rt.call("connect_execute", { tool, arguments: {}, ...(account !== undefined ? { account } : {}) });

  const personal = await exec("echo_whoami", "main");
  const work = await exec("echo_whoami", "a2");
  check("two accounts resolve their own credentials", authOf(personal) === "Bearer key-personal" && authOf(work) === "Bearer key-work", `${personal.text} / ${work.text}`);
  check("account by label (case-insensitive)", authOf(await exec("echo_whoami", "work")) === "Bearer key-work");
  check("omitted account = the default (a2)", authOf(await exec("echo_whoami")) === "Bearer key-work");
  check("secrets.json still read while it exists", authOf(await exec("echo_whoami", "Side project")) === "Bearer key-side");
  check(
    "brokered calls carry the account to Even",
    asks.includes("/connect/call|echo|a2") && asks.includes("/connect/call|echo|main"),
    JSON.stringify(asks),
  );
  const unknown = await exec("echo_whoami", "nobody");
  check("unknown account is a clear error listing accounts", unknown.isError && unknown.text.includes('no account "nobody"') && unknown.text.includes("a2 (Work)"), unknown.text);
  check("pre-accounts service is its implied main account", authOf(await exec("legacy_whoami")) === "Bearer key-legacy");

  // The user makes Personal the default from the UI (Even rewrites accounts.json).
  writeFileSync(join(home, "accounts.json"), JSON.stringify(accountsFile("main")));
  check("default switch takes effect", authOf(await exec("echo_whoami")) === "Bearer key-personal");

  // OAuth refresh is per account.
  const before = refreshes.length;
  const o2 = await exec("oauthy_read", "me@work.com");
  check(
    "401 refreshes only the called account",
    authOf(o2) === "Bearer fresh-a2" && refreshes.slice(before).join(",") === "oauthy|a2" && vault.OAUTHY_TOKEN === "stale-main",
    `${o2.text} refreshes=${refreshes.join(",")}`,
  );
  const o1 = await exec("oauthy_read");
  check("default account refreshes on its own", authOf(o1) === "Bearer fresh-main" && refreshes.slice(-1)[0] === "oauthy|main", o1.text);

  // Listings.
  const st = JSON.parse((await rt.call("connect_status", { service: "echo" })).text);
  const e = st[0];
  check(
    "connect_status lists accounts and the default",
    e.default_account === "main" && e.accounts.length === 3 && e.accounts.find((a) => a.id === "a2")?.connected === true,
    JSON.stringify(st),
  );
  const svcs = JSON.parse((await rt.call("connect_services", {})).text);
  const echo = svcs.find((s) => s.service === "echo");
  const orphanless = svcs.find((s) => s.service === "rz");
  check("connect_services carries accounts", echo.connected && echo.accounts.length === 3 && echo.default_account === "main", JSON.stringify(echo));
  check("legacy service shows its implied account", svcs.find((s) => s.service === "legacy").accounts[0].id === "main");
  check("connect_services ok for single-account service", orphanless.connected === true);

  // Begin: already connected suggests add_account; add_account goes to the bridge.
  const again = await rt.call("connect_begin", { service: "echo" });
  check("begin on a connected service points at add_account", again.text.includes("add_account: true"), again.text);
  begins = [];
  await rt.call("connect_begin", { service: "echo", add_account: true, label: "Client" });
  await new Promise((r) => setTimeout(r, 50));
  check("add_account reaches the bridge", begins[0]?.add_account === true && begins[0]?.label === "Client", JSON.stringify(begins));
} finally {
  rt.child.kill();
}

// ---------- after disconnecting the Work account ----------
// Even removes its keychain items and its accounts.json entry.
delete vault["ECHO_KEY::a2"];
writeFileSync(join(home, "accounts.json"), JSON.stringify(accountsFile("main", false)));
const rt2 = startRuntime();
try {
  await rt2.rpc("initialize", {});
  const gone = await rt2.call("connect_execute", { tool: "echo_whoami", arguments: {}, account: "a2" });
  check("disconnected account is gone", gone.isError && gone.text.includes('no account "a2"'), gone.text);
  const kept = await rt2.call("connect_execute", { tool: "echo_whoami", arguments: {}, account: "Personal" });
  check("the other account still works", authOf(kept) === "Bearer key-personal", kept.text);
} finally {
  rt2.child.kill();
}

// ---------- direct mode: injected account argument ----------
const dm = startRuntime({ EVEN_CONNECT_MODE: "direct" });
try {
  await dm.rpc("initialize", {});
  const tools = (await dm.rpc("tools/list", {})).result.tools;
  const who = tools.find((t) => t.name === "echo_whoami");
  const tr = tools.find((t) => t.name === "rz_transfer");
  check("direct tools get an optional account property", who.inputSchema.properties.account?.type === "string" && !who.inputSchema.required.includes("account"));
  check("a tool with its own account param gets even_account", tr.inputSchema.properties.even_account && tr.inputSchema.properties.account.description === "Destination account.");
  const r = await dm.call("echo_whoami", { account: "a3" });
  check("direct call routes by account, not as an API param", authOf(r) === "Bearer key-side" && !JSON.parse(r.text).url.includes("account"), r.text);
  const t = await dm.call("rz_transfer", { account: "acc_123" });
  check("the tool's own account param still reaches the API", JSON.parse(t.text).url.includes("account=acc_123"), t.text);
} finally {
  dm.child.kill();
}

// ---------- Even not running ----------
rmSync(join(home, "secrets.json"));
const down = startRuntime({ EVEN_BROWSER_URL: "http://127.0.0.1:9", EVEN_BROWSER_TOKEN: "x" });
try {
  await down.rpc("initialize", {});
  const r = await down.call("connect_execute", { tool: "echo_whoami", arguments: {} });
  check("unreachable bridge says to open Even", r.isError && r.text.includes("open Even"), r.text);
  const env = startRuntime({ EVEN_BROWSER_URL: "http://127.0.0.1:9", EVEN_BROWSER_TOKEN: "x", ECHO_KEY__A2: "key-env-work" });
  try {
    await env.rpc("initialize", {});
    writeFileSync(join(home, "accounts.json"), JSON.stringify(accountsFile("a2")));
    const r2 = await env.call("connect_execute", { tool: "echo_whoami", arguments: {} });
    check("env var NAME__<ACCOUNT> still works without Even", authOf(r2) === "Bearer key-env-work", r2.text);
  } finally {
    env.child.kill();
  }
} finally {
  down.child.kill();
}

api.close();
mockBridge.close();
rmSync(dir, { recursive: true, force: true });
rmSync(home, { recursive: true, force: true });
console.log(failures ? `${failures} failure(s)` : "all checks passed");
process.exit(failures ? 1 : 0);
