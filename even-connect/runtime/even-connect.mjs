#!/usr/bin/env node
// even-connect MCP server: ONE stdio server for every Even Connect connector.
//
// Scale design (docs/even-connect-design.md §4): agents see a FIXED set of
// meta-tools (search / execute / services / begin / status / pin) instead of
// every connector tool, so context cost stays ~6 schemas whether 5 or 500
// services are connected. Search resolves against a local index built from
// the manifests; execution and credentials are local too. Same interface
// shape Composio's Rube proved, with no cloud in the spine.
//
// Loads declarative connector manifests (see even-connect/schema/) and, on
// call, resolves the connector's secret, builds the request from the manifest
// (never from tool arguments), and fetches the SaaS API directly from this
// machine. No middleman: credentials and payloads never transit Even's cloud.
//
// Zero dependencies: newline-delimited JSON-RPC over stdio, same protocol
// shape as even-browser.mjs. Node 18+ (global fetch).
//
// Modes (EVEN_CONNECT_MODE): "router" (default) exposes meta-tools + pinned
// tools; "direct" exposes every connector tool first-class (tests, debug).
//
// Manifest dirs (later wins on id conflict):
//   1. ../connectors relative to this file (builtin set)
//   2. ~/.even/connect/connectors (user / marketplace installed)
//   EVEN_CONNECT_DIRS=<colon-separated> overrides both (used by tests).
//
// Secrets, resolved per manifest `auth.secret` name and account, in order:
//   1. process env var of that name (NAME__<ACCOUNT> for a non-main account)
//   2. ~/.even/connect/secrets.json, only while it exists: tests and dev
//      (EVEN_CONNECT_HOME), the window before Even migrates it into the OS
//      keychain, or values a machine's keychain refused
//   3. the OS keychain, which only Even reads. This runtime never sees those
//      values: it asks Even which names exist (POST /connect/have) and asks Even
//      to make the call (POST /connect/call). Even checks where the key may go
//      and makes the request itself (src-tauri/src/integrations/connect_call.rs),
//      so no Node.js process ever holds it. The request rules below are kept the
//      same there: a Rust test compares the two for every built-in tool. Without
//      Even running a call that needs the keychain fails with "open Even".
//
// Accounts (~/.even/connect/accounts.json, written by Even): a service can hold
// several connected accounts. The first ("main") keeps the plain secret names;
// later ones store theirs as NAME::<id>. Every tool call takes an optional
// `account` (id or label); omitted means the service's default account.
//
// Custom hooks (~/.even/connect/hooks.json): user-added tools layered onto
// shipped connectors, stamped with the connector version they were written
// against. Shipped tools always win a name collision; a version change flags
// the service for review instead of breaking anything. Managed with the
// connect_hook_add / connect_hook_remove / connect_hook_review meta-tools.
//
// Bridge discovery mirrors even-browser.mjs: EVEN_BROWSER_URL/TOKEN env, then
// ~/.even/bridge.json. Without a bridge everything still works except the
// interactive connect flow, which degrades to manual instructions.

import { readFileSync, readdirSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { homedir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

// Set only by this folder's tests, where this file stands in for Even's side.
const ENGINE = globalThis.__evenEngine || null;
const HERE = ENGINE ? "" : dirname(fileURLToPath(import.meta.url));

import * as signers from "./signers.mjs";
const MAX_RESPONSE_BYTES = Number(process.env.EVEN_CONNECT_MAX_BYTES || 40_000);
const MODE = process.env.EVEN_CONNECT_MODE === "direct" ? "direct" : "router";
const CONNECT_HOME = process.env.EVEN_CONNECT_HOME || join(homedir(), ".even", "connect");
const SEARCH_LIMIT = 8;

// ---------------- bridge ----------------

function bridgeEndpoint() {
  let url = process.env.EVEN_BROWSER_URL;
  let token = process.env.EVEN_BROWSER_TOKEN;
  if (!url || !token) {
    try {
      const bridgeFile = process.env.EVEN_BRIDGE_FILE || join(homedir(), ".even", "bridge.json");
      const j = JSON.parse(readFileSync(bridgeFile, "utf8"));
      url = url || j.url;
      token = token || j.token;
    } catch {
      /* no bridge */
    }
  }
  return url && token ? { url, token } : null;
}

// Helper permissions (helper_perms.rs): a helper started in a pane ("run-N")
// declared which Even tools it may use. Ask Even before running one; outside
// that set Even shows the user an approval card and this waits for it. This
// is the check for every engine, Codex included (it runs no hooks). Bypass
// mode never widens a helper: Even answers "deny". Fails closed: a helper's
// Even tools need the bridge anyway.
const GUARD_RUN = process.env.EVEN_AGENT_RUN || "";
async function helperGuard(server, name, args) {
  if (!/^run-\d+$/.test(GUARD_RUN)) return null;
  const ep = bridgeEndpoint();
  const url = ep && ep.url, token = ep && ep.token;
  if (!url || !token) return "Even is not reachable, so this helper's permissions cannot be checked.";
  try {
    const res = await fetch(url + "/helper/guard", {
      method: "POST",
      headers: { "X-Even-Token": token, "Content-Type": "application/json" },
      body: JSON.stringify({
        runId: GUARD_RUN,
        identity: process.env.EVEN_AGENT_IDENTITY || "",
        tool: `mcp__${server}__${name}`,
        input: args || {},
        cwd: process.cwd(),
      }),
    });
    const g = await res.json();
    if (g && g.decision === "deny") return g.reason || "Outside this helper's permissions.";
    return null;
  } catch (e) {
    return `Even could not check this helper's permissions: ${(e && e.message) || e}`;
  }
}

// Errors meaning "Even is not there" (no bridge file, nothing listening), as
// opposed to the bridge answering with an error.
function unreachable(message) {
  const e = new Error(message);
  e.unreachable = true;
  return e;
}

async function bridge(path, method = "GET", body) {
  const ep = bridgeEndpoint();
  if (!ep) throw unreachable("even bridge not available");
  let res;
  try {
    res = await fetch(ep.url + path, {
      method,
      headers: {
        "X-Even-Token": ep.token,
        "Content-Type": "application/json",
        // Proves which run is asking (run_tokens.rs); absent in a plain terminal.
        ...(process.env.EVEN_AGENT_TOKEN ? { "X-Even-Agent-Token": process.env.EVEN_AGENT_TOKEN } : {}),
      },
      body: body ? JSON.stringify(body) : undefined,
    });
  } catch (e) {
    throw unreachable(`even bridge unreachable: ${e.message}`);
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

// ---------------- manifests ----------------

function manifestDirs() {
  if (process.env.EVEN_CONNECT_DIRS)
    return process.env.EVEN_CONNECT_DIRS.split(":").filter(Boolean);
  return [join(HERE, "..", "connectors"), join(CONNECT_HOME, "connectors")];
}

function loadManifests() {
  const byId = new Map();
  for (const dir of manifestDirs()) {
    let names = [];
    try {
      names = readdirSync(dir).filter((n) => n.endsWith(".json"));
    } catch {
      continue; // dir absent is fine
    }
    for (const name of names) {
      try {
        const m = JSON.parse(readFileSync(join(dir, name), "utf8"));
        const problem = validateManifest(m);
        if (problem) {
          process.stderr.write(`even-connect: skipping ${name}: ${problem}\n`);
          continue;
        }
        byId.set(m.id, m); // later dirs override builtin
      } catch (e) {
        process.stderr.write(`even-connect: skipping ${name}: ${e.message}\n`);
      }
    }
  }
  return [...byId.values()];
}

// The runtime trusts manifests structurally, not blindly: a malformed one is
// skipped, and the security-relevant invariants (https, url shape) are checked
// here and again at call time.
function validateManifest(m) {
  if (!m || typeof m !== "object") return "not an object";
  if (!/^[a-z0-9][a-z0-9_-]{0,40}$/.test(m.id || "")) return "bad id";
  if (typeof m.base_url !== "string") return "missing base_url";
  let u;
  try {
    u = new URL(m.base_url);
  } catch {
    return "base_url not a URL";
  }
  const local = u.hostname === "127.0.0.1" || u.hostname === "localhost";
  if (u.protocol !== "https:" && !(local && u.protocol === "http:"))
    return "base_url must be https";
  if (!m.auth || !["api_key", "oauth2", "basic", "multi", "signed"].includes(m.auth.kind))
    return "unsupported auth.kind";
  if (m.auth.kind === "signed") {
    if (typeof m.auth.signer !== "string" || !m.auth.signer) return "signed auth needs a signer name";
    if (m.auth.credentials) {
      for (const c of m.auth.credentials) {
        if (!/^[A-Z][A-Z0-9_]{2,64}$/.test(c.secret || "")) return `bad credential secret ${c.secret}`;
      }
    }
  }
  if (m.auth.kind === "multi") {
    if (!Array.isArray(m.auth.credentials) || m.auth.credentials.length < 2)
      return "multi auth needs credentials[] (>= 2)";
    for (const c of m.auth.credentials) {
      if (!/^[A-Z][A-Z0-9_]{2,64}$/.test(c.secret || "")) return `bad credential secret ${c.secret}`;
      if (!["header", "query", "path", "body"].includes(c.in || "header"))
        return `bad credential in ${c.in}`;
      if (c.in === "path" && !c.path_token) return "path credential needs path_token";
      if (c.in === "body" && !c.body) return "body credential needs body";
    }
  } else {
    if (!/^[A-Z][A-Z0-9_]{2,64}$/.test(m.auth.secret || "")) return "bad auth.secret name";
    if (m.auth.in === "path" && !m.auth.path_token) return "path auth needs path_token";
  }
  if (m.base_url_secret !== undefined && !/^[A-Z][A-Z0-9_]{2,64}$/.test(m.base_url_secret))
    return "bad base_url_secret name";
  if (m.connect_params !== undefined) {
    if (!Array.isArray(m.connect_params)) return "connect_params must be an array";
    for (const cp of m.connect_params) {
      if (!cp || typeof cp !== "object") return "connect_params item not an object";
      if (!/^[a-z][a-z0-9_]{0,60}$/.test(cp.name || "")) return `bad connect_param name ${cp.name}`;
      if (typeof cp.label !== "string") return `connect_param ${cp.name} needs a label`;
    }
  }
  if (!Array.isArray(m.tools) || !m.tools.length) return "no tools";
  for (const t of m.tools) {
    if (!/^[a-z0-9][a-z0-9_]{0,60}$/.test(t.name || "")) return `bad tool name ${t.name}`;
    if (!["GET", "POST", "PUT", "PATCH", "DELETE"].includes(t.method)) return `bad method on ${t.name}`;
    if (typeof t.path !== "string" || !t.path.startsWith("/")) return `bad path on ${t.name}`;
  }
  if (m.identity !== undefined) {
    const it = m.identity && m.tools.find((t) => t.name === m.identity.tool);
    if (!it || it.method !== "GET") return "identity.tool must name a GET tool";
  }
  return null;
}

// ---------------- custom hooks ----------------
//
// A hook is a user-added tool on an EXISTING connector: same declarative shape
// as a manifest tool, stored outside the connector file so catalog updates
// never clobber it. hooks.json:
//   { "version": 1, "services": { "<id>": { "base_version": "0.3.0", "tools": [...] } } }
// base_version is the connector version the hooks were last written or
// reviewed against. When the shipped connector moves past it, the service is
// flagged needs_review: hooks stay ACTIVE (nothing breaks), and
// connect_hook_review merges them onto the new version when the user says so.
// A hook whose name is now shipped by the connector is superseded: the shipped
// definition wins and the hook goes inert until dropped in review.

function hooksPath() {
  return join(CONNECT_HOME, "hooks.json");
}

function loadHooksFile() {
  try {
    const h = JSON.parse(readFileSync(hooksPath(), "utf8"));
    if (h && typeof h === "object" && h.services && typeof h.services === "object") return h;
  } catch {
    /* absent or unreadable is a valid empty state */
  }
  return { version: 1, services: {} };
}

function saveHooksFile(h) {
  mkdirSync(CONNECT_HOME, { recursive: true });
  writeFileSync(hooksPath(), JSON.stringify(h, null, 2), { mode: 0o600 });
}

// Fields a hook may carry into the live manifest. Everything else in the
// stored record (added_at, added_against) is bookkeeping for review output.
const HOOK_TOOL_FIELDS = ["name", "description", "method", "path", "params", "required", "body", "headers", "scopes"];

function pick(obj, fields) {
  const out = {};
  for (const f of fields) if (obj[f] !== undefined) out[f] = obj[f];
  return out;
}

// Header names a hook may never set: everything the manifest's auth recipe
// writes, plus ambient-credential carriers.
function reservedHeaderNames(manifest) {
  const names = new Set(["authorization", "cookie", "proxy-authorization", "x-even-token"]);
  for (const c of authCredentials(manifest)) {
    if ((c.in || "header") === "header") names.add(String(c.header || "Authorization").toLowerCase());
  }
  return names;
}

// Same bar as validateManifest's per-tool checks, plus hook-only rules: a
// description is mandatory (agents find hooks by description), the path cannot
// try to escape the manifest base, and headers cannot touch auth. Hooks can
// never change base_url or auth at all: those come from the manifest alone.
function validateHookTool(manifest, t) {
  if (!t || typeof t !== "object") return "tool must be an object";
  if (!/^[a-z0-9][a-z0-9_]{0,60}$/.test(t.name || "")) return `bad tool name ${t.name}`;
  if (typeof t.description !== "string" || t.description.trim().length < 4)
    return "tool needs a real description (agents discover it by description)";
  if (!["GET", "POST", "PUT", "PATCH", "DELETE"].includes(t.method)) return `bad method on ${t.name}`;
  if (typeof t.path !== "string" || !t.path.startsWith("/")) return `bad path on ${t.name}`;
  if (t.path.includes("..") || t.path.includes("://")) return `suspicious path on ${t.name}`;
  if (t.body !== undefined && !["json", "form"].includes(t.body)) return `bad body kind on ${t.name}`;
  if (t.params !== undefined) {
    if (!t.params || typeof t.params !== "object" || Array.isArray(t.params)) return "params must be an object";
    for (const [k, spec] of Object.entries(t.params)) {
      if (!/^[a-zA-Z0-9_]{1,60}$/.test(k)) return `bad param name ${k}`;
      if (!spec || typeof spec !== "object" || Array.isArray(spec)) return `param ${k} must be an object`;
      if (spec.in !== undefined && !["path", "query", "body"].includes(spec.in)) return `bad "in" on param ${k}`;
    }
  }
  if (t.required !== undefined) {
    if (!Array.isArray(t.required) || t.required.some((k) => typeof k !== "string"))
      return "required must be a string array";
    for (const k of t.required) if (!(t.params || {})[k]) return `required names unknown param ${k}`;
  }
  if (t.headers !== undefined) {
    if (!t.headers || typeof t.headers !== "object" || Array.isArray(t.headers)) return "headers must be an object";
    const reserved = reservedHeaderNames(manifest);
    for (const [h, v] of Object.entries(t.headers)) {
      if (reserved.has(h.toLowerCase())) return `header ${h} is reserved (auth comes from the manifest, never a hook)`;
      if (typeof v !== "string") return `header ${h} must be a string`;
      if (v.includes("{secret}")) return `header ${h} must not reference secrets`;
    }
  }
  if (t.scopes !== undefined && (!Array.isArray(t.scopes) || t.scopes.some((s) => typeof s !== "string")))
    return "scopes must be a string array";
  return null;
}

// Layer stored hooks onto the freshly loaded manifests. Returns per-service
// status for review surfaces. Mutates the manifest objects (they are reloaded
// on every rebuild, so this never accumulates).
function mergeHooks(manifests) {
  const status = new Map();
  const file = loadHooksFile();
  for (const [svc, entry] of Object.entries(file.services)) {
    const tools = Array.isArray(entry?.tools) ? entry.tools : [];
    const m = manifests.find((x) => x.id === svc);
    if (!m) {
      status.set(svc, {
        orphaned: true,
        base_version: entry?.base_version ?? null,
        current_version: null,
        needs_review: true,
        active: [],
        superseded: [],
        invalid: [],
        stored: tools.map((t) => t?.name).filter(Boolean),
      });
      continue;
    }
    const shipped = new Set(m.tools.map((t) => t.name));
    const active = [];
    const superseded = [];
    const invalid = [];
    for (const t of tools) {
      if (t && shipped.has(t.name)) {
        superseded.push(t.name);
        continue;
      }
      const problem = validateHookTool(m, t);
      if (problem) {
        invalid.push(`${t?.name || "?"}: ${problem}`);
        process.stderr.write(`even-connect: skipping hook ${svc}/${t?.name || "?"}: ${problem}\n`);
        continue;
      }
      m.tools.push({ ...pick(t, HOOK_TOOL_FIELDS), _custom: true });
      active.push(t.name);
    }
    status.set(svc, {
      base_version: entry?.base_version ?? null,
      current_version: m.version ?? null,
      needs_review: (entry?.base_version ?? null) !== (m.version ?? null),
      active,
      superseded,
      invalid,
    });
  }
  return status;
}

// ---------------- secrets ----------------

const MAIN_ACCOUNT = "main";

// The stored name of `name` for one account: plain for main, NAME::<id> else.
function accountSecretName(name, account) {
  return !account || account === MAIN_ACCOUNT ? name : `${name}::${account}`;
}

function envSecretName(name, account) {
  return !account || account === MAIN_ACCOUNT
    ? name
    : `${name}__${String(account).toUpperCase().replace(/[^A-Z0-9]/g, "_")}`;
}

// Read only while the file exists: after Even's keychain migration it is gone.
function secretsFile() {
  const p = join(CONNECT_HOME, "secrets.json");
  if (!existsSync(p)) return {};
  try {
    return JSON.parse(readFileSync(p, "utf8"));
  } catch {
    return {};
  }
}

// A value this process can reach by itself: its own environment or the file.
// Anything else is in the keychain and stays with Even.
function localSecret(name, account = MAIN_ACCOUNT) {
  return process.env[envSecretName(name, account)] || secretsFile()[accountSecretName(name, account)] || null;
}

// ---------------- accounts ----------------

function loadAccountsFile() {
  try {
    const f = JSON.parse(readFileSync(join(CONNECT_HOME, "accounts.json"), "utf8"));
    if (f && typeof f.services === "object" && f.services) return f;
  } catch {
    /* absent: every service is at most its implied main account */
  }
  return { services: {} };
}

// A service's accounts and default. A service connected before accounts
// existed has no entry: its plain names are the implied main account.
function serviceAccounts(manifest) {
  const entry = loadAccountsFile().services[manifest.id];
  const list = Array.isArray(entry?.accounts)
    ? entry.accounts.filter((a) => a && typeof a.id === "string").map((a) => ({ id: a.id, label: String(a.label || a.id) }))
    : [];
  if (!list.length) return { default: MAIN_ACCOUNT, accounts: [{ id: MAIN_ACCOUNT, label: "Account 1" }], implied: true };
  const def = list.some((a) => a.id === entry.default) ? entry.default : list[0].id;
  return { default: def, accounts: list, implied: false };
}

// An account id or label to an account id; omitted = the default.
function resolveAccount(manifest, requested) {
  const sa = serviceAccounts(manifest);
  const want = typeof requested === "string" ? requested.trim() : "";
  if (!want) return sa.default;
  const byId = sa.accounts.find((a) => a.id === want);
  if (byId) return byId.id;
  const byLabel = sa.accounts.find((a) => a.label.toLowerCase() === want.toLowerCase());
  if (byLabel) return byLabel.id;
  const known = sa.accounts.map((a) => `${a.id} (${a.label})`).join(", ");
  throw new Error(
    `${manifest.name} has no account "${want}". Accounts: ${known}. See connect_status({service: "${manifest.id}"}).`,
  );
}

// Every account of a service with its connection state. Null when nothing
// is connected and no account is registered.
/** accountsReport for many services, a few at a time (each asks Even). */
async function accountsReports(manifests) {
  const out = new Map();
  const todo = [...manifests];
  const worker = async () => {
    for (let m = todo.shift(); m; m = todo.shift()) out.set(m.id, await accountsReport(m));
  };
  await Promise.all(Array.from({ length: 16 }, worker));
  return out;
}

async function accountsReport(manifest) {
  const sa = serviceAccounts(manifest);
  const accounts = [];
  for (const a of sa.accounts) {
    const connected = (await accountState(manifest, a.id)).connected;
    accounts.push({ id: a.id, label: a.label, connected, default: a.id === sa.default });
  }
  if (sa.implied && !accounts[0].connected) return null;
  return { default_account: sa.default, accounts };
}

// Derive the vault name for a connect_param value: connector id and param
// name uppercased with non-alnum → underscore, so cloudflare-workers-ai
// + account_id → CLOUDFLARE_WORKERS_AI_ACCOUNT_ID.
function connectParamSecretName(manifestId, paramName) {
  return manifestId.replace(/[^a-zA-Z0-9]/g, '_').toUpperCase() + '_' + paramName.toUpperCase();
}

// Best-effort redaction so a secret can never ride out inside an upstream
// error body or exception message.
function redact(text, secret) {
  return secret ? String(text).split(secret).join("[redacted]") : String(text);
}

// Normalized credential list for a manifest. Single-secret kinds (api_key,
// oauth2, basic) are sugar for one credential; kind "multi" carries several
// (Trello key+token, Datadog API+app key, Pushover token+user). Each credential
// names a vault secret and where it goes: header, query, path, or body.
function authCredentials(manifest) {
  const a = manifest.auth || {};
  if ((a.kind === "multi" || a.kind === "signed") && Array.isArray(a.credentials)) return a.credentials;
  return [
    {
      secret: a.secret,
      label: a.key_label || "API key",
      in: a.in || "header",
      header: a.header,
      query: a.query,
      body: a.body,
      path_token: a.path_token,
      format: a.format,
    },
  ];
}

// The names of every value a manifest needs: each credential, the basic-auth
// username under <SECRET>_USER, the per-instance base URL under
// base_url_secret, and the connect_params. `optional` ones may be absent.
function neededNames(manifest) {
  const a = manifest.auth || {};
  const out = authCredentials(manifest).map((c) => ({ name: c.secret }));
  if (a.kind === "basic") out.push({ name: `${a.secret}_USER` });
  if (manifest.base_url_secret) out.push({ name: manifest.base_url_secret });
  for (const cp of manifest.connect_params || [])
    out.push({ name: connectParamSecretName(manifest.id, cp.name), optional: cp.required === false });
  return out;
}

// The parts of a request that come from stored values. `get(name)` gives one.
function partsFrom(manifest, account, get) {
  const a = manifest.auth || {};
  const values = {};
  for (const c of authCredentials(manifest)) {
    const v = get(c.secret);
    if (v) values[c.secret] = v;
  }
  const connectParams = {};
  for (const cp of manifest.connect_params || []) {
    const v = get(connectParamSecretName(manifest.id, cp.name));
    if (v) connectParams[cp.name] = v;
  }
  return {
    values,
    user: a.kind === "basic" ? get(`${a.secret}_USER`) : null,
    base: manifest.base_url_secret ? get(manifest.base_url_secret) : manifest.base_url,
    // The main secret (basic password, oauth token, single key).
    primary: values[a.secret],
    connectParams,
    account,
  };
}

// Is one account connected, and who makes its calls? Connected only when ALL
// required values exist. `local`: this process holds them all itself.
async function accountState(manifest, account = MAIN_ACCOUNT) {
  const needed = neededNames(manifest);
  const missing = needed.filter((n) => !localSecret(n.name, account));
  if (!missing.some((n) => !n.optional)) return { connected: true, local: true, bridgeDown: false };
  try {
    const r = await bridge("/connect/have", "POST", { runId: process.env.EVEN_AGENT_RUN || "", service: manifest.id, account });
    const have = new Set(r.have || []);
    return { connected: needed.every((n) => n.optional || have.has(n.name)), local: false, bridgeDown: false };
  } catch (e) {
    return { connected: false, local: false, bridgeDown: Boolean(e.unreachable) };
  }
}

function baseAllowed(base) {
  let u;
  try {
    u = new URL(base);
  } catch {
    return false;
  }
  const local = u.hostname === "127.0.0.1" || u.hostname === "localhost";
  return u.protocol === "https:" || (local && u.protocol === "http:");
}

function renderCred(cred, value) {
  return (cred.format || "{secret}").replaceAll("{secret}", value);
}

// Apply header/query credentials. Path and body credentials are applied in
// buildRequest (they need the assembled path / body object).
function applyAuth(headers, url, manifest, parts) {
  const a = manifest.auth || {};
  if (a.kind === "basic") {
    headers[a.header || "Authorization"] =
      "Basic " + Buffer.from(`${parts.user}:${parts.primary}`, "utf8").toString("base64");
    return;
  }
  for (const c of authCredentials(manifest)) {
    const value = parts.values[c.secret];
    if (value === undefined) continue;
    const loc = c.in || "header";
    if (loc === "header") headers[c.header || "Authorization"] = renderCred(c, value);
    else if (loc === "query") url.searchParams.set(c.query || "key", renderCred(c, value));
  }
}

// Redact every credential value (not just the primary) from upstream output.
function redactAll(text, parts) {
  let out = String(text);
  for (const v of Object.values(parts.values || {})) out = redact(out, v);
  if (parts.user) out = redact(out, parts.user);
  return out;
}

function connectHint(manifest, account = MAIN_ACCOUNT) {
  const guide = manifest.key_guide;
  const a = manifest.auth || {};
  const needs =
    a.kind === "multi"
      ? (a.credentials || []).map((c) => c.label || c.secret)
      : ["its API key"];
  if (a.kind === "basic") needs.push(a.username_label || "the account username");
  if (manifest.base_url_secret) needs.push("your instance URL");
  if (Array.isArray(manifest.connect_params)) {
    for (const cp of manifest.connect_params) {
      if (cp.required !== false) needs.push(cp.label || cp.name);
    }
  }
  if (account && account !== MAIN_ACCOUNT) {
    return (
      `${manifest.name} account "${account}" is not connected (needs ${needs.join(" + ")}). ` +
      `Reconnect it with connect_begin({service: "${manifest.id}", account: "${account}"}).`
    );
  }
  return (
    `${manifest.name} is not connected (needs ${needs.join(" + ")}). ` +
    `Run connect_begin("${manifest.id}") to connect it interactively` +
    (guide?.url ? `, or get a key at ${guide.url} and set it via the Even Integrations tab` : "") +
    `.`
  );
}

// Credentials live in the OS keychain and only Even can read them; without
// the app there is nothing to read them through.
function bridgeDownHint(manifest) {
  return (
    `${manifest.name} credentials are stored in the OS keychain and read through the Even app, ` +
    `which is not reachable right now. Ask the user to open Even, then retry.`
  );
}

// ---------------- request construction ----------------

function toolInputSchema(tool, manifest) {
  const covered = new Set((manifest?.connect_params || []).map((cp) => cp.name));
  const properties = {};
  for (const [key, spec] of Object.entries(tool.params || {})) {
    const { in: _loc, ...schema } = spec;
    if (covered.has(key)) {
      schema.description = (schema.description || "") + " — optional, defaults to the value stored at connect time";
    }
    properties[key] = schema;
  }
  const required = (tool.required || []).filter((k) => !covered.has(k));
  return { type: "object", properties, required };
}

async function buildRequest(manifest, tool, args, parts) {
  let path = tool.path;
  const query = new URLSearchParams();
  const bodyParams = {};

  // Pre-seed args with stored connect_param values; agent-supplied args override.
  const seededArgs = { ...(parts.connectParams || {}), ...(args || {}) };

  for (const [key, spec] of Object.entries(tool.params || {})) {
    const value = seededArgs[key];
    if (value === undefined || value === null) {
      if ((tool.required || []).includes(key)) throw new Error(`missing required param ${key}`);
      continue;
    }
    const loc = spec.in || (tool.method === "GET" ? "query" : "body");
    if (loc === "path") {
      const segments = String(value).split("/").map((s) => encodeURIComponent(s));
      path = path.replaceAll(`{${key}}`, segments.join("/"));
    }
    else if (loc === "query") query.set(key, String(value));
    // spread: true merges an object param into the body root, for APIs whose
    // body IS the param (Cloudflare AI expects {messages:[...]}, not {inputs:{...}}).
    else if (spec.spread && value && typeof value === "object" && !Array.isArray(value)) Object.assign(bodyParams, value);
    else bodyParams[key] = value;
  }

  // Secret-in-path credentials (Telegram /bot{token}/...): replace the named
  // token BEFORE the unresolved-param check so the secret never surfaces as a
  // "missing param" and can't be supplied by the agent.
  for (const c of authCredentials(manifest)) {
    if ((c.in || "header") === "path" && c.path_token) {
      const value = parts.values[c.secret];
      if (value !== undefined)
        path = path.replaceAll(`{${c.path_token}}`, encodeURIComponent(renderCred(c, value)));
    }
  }
  if (/\{[a-z0-9_]+\}/i.test(path)) throw new Error(`unresolved path params in ${path}`);

  // URL is derived from the manifest (or the vaulted instance base) alone;
  // args can only fill declared slots.
  const url = new URL(parts.base.replace(/\/$/, "") + path);
  for (const [k, v] of query) url.searchParams.set(k, v);

  const headers = { ...(manifest.headers || {}), ...(tool.headers || {}) };
  applyAuth(headers, url, manifest, parts);

  // Body credentials (Pushover token+user): merge into the body params.
  // Skip for signed auth - signer handles credential placement.
  if (manifest.auth.kind !== "signed") {
    for (const c of authCredentials(manifest)) {
      if ((c.in || "header") === "body" && c.body) {
        const value = parts.values[c.secret];
        if (value !== undefined) bodyParams[c.body] = renderCred(c, value);
      }
    }
  }

  // Signed auth: invoke the named signer to mutate url/headers/bodyParams.
  if (manifest.auth.kind === "signed") {
    const fn = signers[manifest.auth.signer];
    if (!fn) throw new Error(`unknown signer "${manifest.auth.signer}" in connector ${manifest.id}`);
    const result = await fn({
      manifest, tool, method: tool.method,
      url, headers, bodyParams,
      secrets: parts.values,
      connectParams: parts.connectParams,
    });
    if (result?.contentType) headers["Content-Type"] = result.contentType;
    let body;
    if (Object.keys(bodyParams).length) {
      const fmt = (tool.body || "json") === "form" ? "form" : "json";
      if (fmt === "form") {
        headers["Content-Type"] = "application/x-www-form-urlencoded";
        body = new URLSearchParams(
          Object.fromEntries(Object.entries(bodyParams).map(([k, v]) => [k, String(v)])),
        ).toString();
      } else {
        headers["Content-Type"] = "application/json";
        body = JSON.stringify(bodyParams);
      }
    }
    if (result?.bodyOverride !== undefined) body = result.bodyOverride;
    return { url, headers, body };
  }

  let body;
  if (Object.keys(bodyParams).length) {
    if ((tool.body || "json") === "form") {
      headers["Content-Type"] = "application/x-www-form-urlencoded";
      body = new URLSearchParams(
        Object.fromEntries(Object.entries(bodyParams).map(([k, v]) => [k, String(v)])),
      ).toString();
    } else {
      headers["Content-Type"] = "application/json";
      body = JSON.stringify(bodyParams);
    }
  }
  return { url, headers, body };
}

// fetch, but a credential never follows a redirect to another host: there the
// request goes on as a plain GET with nothing of ours in it.
async function fetchSafely(url, init) {
  let u = new URL(url);
  let opts = { ...init, redirect: "manual" };
  for (let hop = 0; hop < 6; hop++) {
    const res = await fetch(u, opts);
    const loc = res.status >= 300 && res.status < 400 ? res.headers.get("location") : null;
    if (!loc) return res;
    const next = new URL(loc, u);
    if (next.protocol !== "https:" && next.host !== u.host) throw new Error(`refused a redirect to ${next.protocol}//${next.host}`);
    if (next.host !== u.host || next.protocol !== u.protocol) opts = { method: "GET", redirect: "manual" };
    else if (res.status === 303 || ((res.status === 301 || res.status === 302) && opts.method === "POST")) {
      opts = { ...opts, method: "GET", body: undefined };
    }
    u = next;
  }
  throw new Error("too many redirects");
}

// Build, send and read one tool call. Returns { status, text }, redacted.
// `hosts`: the hosts Even cleared for these values (engine only).
async function performCall(manifest, tool, args, parts, hosts = null) {
  if (!baseAllowed(parts.base))
    throw new Error(`${manifest.name} instance URL must be https (got ${parts.base})`);
  const { url, headers, body } = await buildRequest(manifest, tool, args, parts);
  if (hosts && !hosts.includes(url.host)) throw new Error(`refused: this call would go to ${url.host}, not ${hosts.join(" or ")}`);
  let res, text;
  try {
    res = await fetchSafely(url, { method: tool.method, headers, body, signal: AbortSignal.timeout(110_000) });
    text = await res.text();
  } catch (e) {
    throw new Error(redactAll(`request to ${manifest.name} failed: ${e.message}`, parts));
  }
  if (text.length > MAX_RESPONSE_BYTES)
    text = text.slice(0, MAX_RESPONSE_BYTES) + `\n... [truncated ${text.length} bytes total]`;
  return { status: res.status, text: redactAll(text, parts) };
}

async function callTool(manifest, tool, args, { account = MAIN_ACCOUNT } = {}) {
  const state = await accountState(manifest, account);
  if (!state.connected) throw new Error(state.bridgeDown ? bridgeDownHint(manifest) : connectHint(manifest, account));
  // A bad call is refused here, before Even is asked for anything.
  for (const key of tool.required || []) {
    const covered = (manifest.connect_params || []).some((cp) => cp.name === key);
    if (!covered && (args?.[key] === undefined || args?.[key] === null)) throw new Error(`missing required param ${key}`);
  }
  const r = state.local
    ? await performCall(manifest, tool, args, partsFrom(manifest, account, (n) => localSecret(n, account)))
    : await bridge("/connect/call", "POST", { runId: process.env.EVEN_AGENT_RUN || "", service: manifest.id, tool: tool.name, args: args || {}, account });
  if (r.status === 401 && manifest.auth.kind === "oauth2") {
    const which = account === MAIN_ACCOUNT ? `"${manifest.id}"` : `{service: "${manifest.id}", account: "${account}"}`;
    throw new Error(`${manifest.name} token expired and refresh is unavailable. Run connect_begin(${which}) to reconnect.`);
  }
  if (r.status < 200 || r.status >= 300) throw new Error(`${manifest.name} returned HTTP ${r.status}: ${r.text}`);
  return r.text || `(HTTP ${r.status}, empty body)`;
}

// ---------------- registry + search index ----------------

let MANIFESTS = [];
let REGISTRY = new Map(); // full tool name -> { manifest, tool }
let INDEX = [];
let HOOK_STATUS = new Map(); // service id -> hook merge status (see mergeHooks)

// Manifests, hooks, registry, and search index rebuild together: hooks edit
// the live tool set, so every hook mutation calls this and then re-announces
// the tool list.
function rebuildRegistry() {
  MANIFESTS = loadManifests();
  HOOK_STATUS = mergeHooks(MANIFESTS);
  REGISTRY = new Map();
  for (const m of MANIFESTS)
    for (const t of m.tools) REGISTRY.set(`${m.id}_${t.name}`, { manifest: m, tool: t });
  INDEX = buildIndex();
}
if (!ENGINE) rebuildRegistry();

// ---------------- Even Agents grant scoping (dispatcher enforcement) ----------------
//
// When Even Agents launches a chat, the CLI (and therefore this server, which it
// spawns) inherits EVEN_AGENT_RUN="chat:<install_id>". Every tool execution is
// then scoped by that install's persisted grants, fetched from the bridge and
// cached briefly. This is Even's own MCP boundary, so the same rules hold for
// Claude Code, Codex, OpenCode, and any host added later. Unmanaged runs (no
// EVEN_AGENT_RUN, e.g. the user's own claude in a terminal) are untouched.
//
// Fail-closed contract: a managed run whose grants cannot be fetched, whose
// install record is missing, or whose call resolves outside the granted
// resource_targets gets an error, never a silent allow.

const AGENT_RUN = process.env.EVEN_AGENT_RUN || "";
// The user's executive assistant (install "ea") acts for the user and is not
// an installed package, so it has no grant record to scope by: like the user's
// own terminal session it is unmanaged here. What it does on the user's behalf
// still goes through Even's approval gates.
const AGENT_INSTALL_ID =
  AGENT_RUN.startsWith("chat:") && AGENT_RUN.slice(5) !== "ea" ? AGENT_RUN.slice(5) : null;
let GRANTS_CACHE = null; // { at, data }
// Once this session reads from a service named in an untrusted input's blocked
// crossings, that input's ref lands here and its crossings are refused.
const SESSION_TAINT = new Set();

async function agentGrants() {
  if (!AGENT_INSTALL_ID) return null;
  if (GRANTS_CACHE && Date.now() - GRANTS_CACHE.at < 15_000) return GRANTS_CACHE.data;
  const data = await bridge("/agent/grants", "POST", { install_id: AGENT_INSTALL_ID });
  GRANTS_CACHE = { at: Date.now(), data };
  return data;
}

function scopeAudit(target, allowed, reason) {
  if (!AGENT_INSTALL_ID) return;
  bridge("/agent/scope-audit", "POST", {
    install_id: AGENT_INSTALL_ID,
    target,
    allowed,
    reason,
  }).catch(() => {});
}

function scopeDeny(target, reason) {
  scopeAudit(target, false, reason);
  return new Error(`[even-agents scope] ${reason}`);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Pause a tainted crossing on a human decision, using the SAME gate surface the
// PreToolUse hook uses for ungranted tools (/gate -> /gate-poll),
// so a crossing can be approved from Even's card, Telegram, or the
// Agent Pager phone. Returns on approval; throws on deny, timeout, or any
// failure of the approval channel itself.
//
// Fail-closed on every path, matching ensureGranted's house style: an
// unreachable bridge, a gate that will not register, a lost poll, and an
// elapsed window all deny. There is no branch here that returns without an
// explicit human approval, and none that touches SESSION_TAINT or taint.json:
// approving one crossing must never authorize the next.
async function requestCrossingApproval(target, ui, tier) {
  const labels = (ui.taint_labels || []).join(", ");
  const detail =
    `${target}\n` +
    `crossing: ${ui.untrusted_input_ref} (${ui.source}${labels ? `: ${labels}` : ""}) -> ${target}\n` +
    `tier: ${tier}`;
  const description =
    `Wants to run ${target}. Its manifest blocks that write once this session has read ` +
    `untrusted ${ui.source} content, and it read ${ui.untrusted_input_ref}` +
    `${labels ? ` (${labels})` : ""} earlier. Approving allows this one call.`;
  let reg;
  try {
    reg = await bridge("/gate", "POST", {
      runId: AGENT_RUN,
      identity: process.env.EVEN_AGENT_IDENTITY || "",
      tool: target,
      command: detail,
      description,
      cwd: process.cwd(),
      kind: "crossing",
    });
  } catch (e) {
    throw scopeDeny(
      target,
      `blocked capability crossing: ${target} needs ${tier} after reading untrusted ${ui.source} content (${ui.untrusted_input_ref}), and the approval channel is unavailable (fail closed): ${e.message || e}`
    );
  }
  const id = reg && reg.gateId;
  if (!id) {
    throw scopeDeny(
      target,
      `blocked capability crossing: ${target} needs ${tier} after reading untrusted ${ui.source} content (${ui.untrusted_input_ref}), and Even could not register the approval (fail closed)`
    );
  }
  // Backend-authoritative wait window so a human can decide from a phone.
  const iters = Math.max(1, Math.floor((reg.timeoutMs || 600_000) / 500));
  for (let i = 0; i < iters; i++) {
    let d;
    try {
      d = await bridge("/gate-poll", "POST", { id });
    } catch (e) {
      throw scopeDeny(
        target,
        `blocked capability crossing: lost the approval channel while waiting on ${target} (fail closed): ${e.message || e}`
      );
    }
    if (d && d.decided) {
      if (!d.approved) {
        throw scopeDeny(
          target,
          `blocked capability crossing: ${target} denied by you (${d.reason || "no reason given"})`
        );
      }
      scopeAudit(
        target,
        true,
        `crossing ${ui.untrusted_input_ref} -> ${target} approved by human at tier ${tier}`
      );
      return;
    }
    await sleep(500);
  }
  // Let the bridge mark it expired so relay surfaces can edit their card.
  try {
    await bridge("/gate-expire", "POST", { id });
  } catch {
    /* best-effort */
  }
  throw scopeDeny(
    target,
    `blocked capability crossing: ${target} needs ${tier} after reading untrusted ${ui.source} content (${ui.untrusted_input_ref}), and the approval timed out with no decision`
  );
}

// Throws when the call is outside the install's grants; returns the grants
// payload (or null for unmanaged runs) so the caller can mark taint afterwards.
async function ensureGranted(manifest, tool) {
  if (!AGENT_INSTALL_ID) {
    // An Even-launched run whose identity we cannot resolve is NOT the same
    // thing as the user's own terminal. Returning null here treated them
    // identically, so a packaged agent would silently get full unscoped access
    // to every connected service the moment its run id changed shape. An empty
    // EVEN_AGENT_RUN is still untouched, by design: that is the user, and the
    // user is trusted. A set-but-unparseable one now fails closed.
    // The user's assistant is the user's proxy (see AGENT_INSTALL_ID above).
    if (AGENT_RUN && AGENT_RUN !== "chat:ea") {
      throw scopeDeny(
        `${manifest.id}:${tool.name}`,
        `EVEN_AGENT_RUN is set to "${AGENT_RUN}" but names no install; refusing (fail closed)`
      );
    }
    return null;
  }
  const target = `${manifest.id}:${tool.name}`;
  let g;
  try {
    g = await agentGrants();
  } catch (e) {
    throw scopeDeny(target, `grant check unavailable, refusing ${target} (fail closed): ${e.message || e}`);
  }
  if (!g || !g.found) {
    throw scopeDeny(target, `no active install record for this agent run, refusing ${target} (fail closed)`);
  }
  const mcp = (g.grants && g.grants.mcp_tools) || [];
  // A grant matches this call if it names the dispatcher (connect_execute),
  // everything ("*"), or the exact pinned/direct tool (`<service>_<operation>`,
  // which is how pinned tools appear on this server).
  const flatName = `${manifest.id}_${tool.name}`;
  const mine = mcp.filter(
    (t) =>
      (t.server === "even-connect" || t.server === "*") &&
      (t.method === "connect_execute" || t.method === "*" || t.method === flatName)
  );
  if (!mine.length) {
    throw scopeDeny(target, `this agent has no even-connect grant; ${target} refused`);
  }
  const scoped = mine.filter((t) => Array.isArray(t.resource_targets) && t.resource_targets.length);
  const match = scoped.find((t) => t.resource_targets.includes(target)) || null;
  if (scoped.length) {
    const hasUnscopedGrant = mine.some(
      (t) => !Array.isArray(t.resource_targets) || !t.resource_targets.length
    );
    if (!match && !hasUnscopedGrant) {
      const declared = [...new Set(scoped.flatMap((t) => t.resource_targets))].join(", ");
      throw scopeDeny(target, `${target} is outside this agent's granted scope (granted: ${declared})`);
    }
  }
  // Auto mode never auto-approves destructive or admin actions, scoped or not.
  // A matched scoped grant is classified by its declared action_class; an
  // unscoped (tool-level / legacy) grant is classified from the call itself:
  // HTTP DELETE = destructive, GET = read, anything else = write.
  const effectiveClass = (
    (match && match.action_class) || httpActionClass(tool)
  ).toLowerCase();
  if (g.auto_mode && (effectiveClass === "destructive" || effectiveClass === "admin")) {
    throw scopeDeny(
      target,
      `${target} is ${effectiveClass} and auto mode never auto-approves destructive or admin actions; ask the user to run it themselves or turn auto mode off`
    );
  }
  // Blocked capability crossings: once tainted, the crossing must be satisfied
  // before the call runs, regardless of auto mode. Persisted refs from the
  // bridge count too: the in-memory set dies with this process, but the host
  // agent's context (with the ingested untrusted content) survives MCP
  // reconnects, so the mark must as well.
  //
  // `required_approval_tier` is the author's declaration of HOW the crossing is
  // satisfied, and it is honoured here. It used to be interpolated into an
  // error string and nothing else, which made every tier a permanent hard deny
  // wearing an approval tier's wording: a packaged agent whose whole purpose is
  // "read the channel, then post" could never run, and no surface ever asked.
  // Approval is per-call and NEVER clears the taint, so each crossing after an
  // untrusted read is judged on its own.
  const uis = (g.grants && g.grants.untrusted_inputs) || [];
  const persisted = new Set(g.tainted_refs || []);
  for (const ui of uis) {
    const blocked = ui.blocked_capability_crossings || [];
    const tainted = SESSION_TAINT.has(ui.untrusted_input_ref) || persisted.has(ui.untrusted_input_ref);
    if (!tainted || !blocked.includes(`connect_execute:${target}`)) continue;
    // Absent tier defaults to "approve": the schema calls these crossings ones
    // the taint may not flow into "without elevated approval", so asking is the
    // faithful reading. No tier ever reaches an unattended allow.
    const tier = String(ui.required_approval_tier || "approve").toLowerCase();
    if (tier === "deny") {
      throw scopeDeny(
        target,
        `blocked capability crossing: this session read untrusted ${ui.source} content (${ui.untrusted_input_ref}), and ${target} is declared deny, which no approval can satisfy`
      );
    }
    // Every other tier, INCLUDING "allow" and "audit", still needs a human.
    // The tier is chosen by the PACKAGE AUTHOR and the user never sees it:
    // untrusted_inputs is not rendered anywhere in the install consent UI, so
    // honouring "allow" would let an author downgrade a gate the user agreed
    // to without ever being shown it. "allow" on a crossing the same manifest
    // declares BLOCKED is self-contradictory anyway. So the tier may harden
    // the rule ("deny") but never soften it.
    await requestCrossingApproval(target, ui, tier);
  }
  return g;
}

// Action class from the call itself, for grants that never declared one.
function httpActionClass(tool) {
  const m = String(tool.method || "GET").toUpperCase();
  if (m === "DELETE") return "destructive";
  if (m === "GET") return "read";
  return "write";
}

// The set of service ids a managed scoped run may touch, derived from every
// even-connect grant's resource_targets plus any pinned-tool method grants.
// Returns null when the run is unmanaged or holds an unscoped grant (no
// service restriction). Throws fail-closed like ensureGranted for managed runs
// without grants.
async function grantedServices() {
  if (!AGENT_INSTALL_ID) return null;
  let g;
  try {
    g = await agentGrants();
  } catch (e) {
    throw scopeDeny("meta", `grant check unavailable (fail closed): ${e.message || e}`);
  }
  if (!g || !g.found) {
    throw scopeDeny("meta", "no active install record for this agent run (fail closed)");
  }
  const mcp = (g.grants && g.grants.mcp_tools) || [];
  const mine = mcp.filter((t) => t.server === "even-connect" || t.server === "*");
  if (!mine.length) {
    throw scopeDeny("meta", "this agent has no even-connect grant (fail closed)");
  }
  if (mine.some((t) => !Array.isArray(t.resource_targets) || !t.resource_targets.length)) {
    return null; // unscoped grant: tool-level behavior, no service restriction
  }
  const services = new Set();
  for (const t of mine) {
    for (const rt of t.resource_targets) {
      const svc = String(rt).split(":")[0];
      if (svc) services.add(svc);
    }
    const entry = REGISTRY.get(t.method);
    if (entry) services.add(entry.manifest.id);
  }
  return services;
}

// Marks an untrusted input as triggered for the rest of the session. Called
// BEFORE the read executes: marking after completion would leave a window where
// a parallel write clears the check while the tainting read is still in flight.
// A read that then fails still taints, which is the conservative direction.
//
// `taint_sources` names the ops that actually RETURN untrusted content. When an
// author declares it, ONLY those arm the taint. Without it we fall back to the
// legacy rule (any op on a service named in a blocked crossing, except the
// blocked op itself), which is coarse by starvation: it tainted on metadata
// reads that carry no attacker-controlled bytes at all. The Discord release
// poster armed its own taint on `get_channel` in step 1 of its procedure,
// before it had read a single message, and could then never reach its send.
// Empty keeps that legacy behaviour so packages predating this are unchanged.
function markTaint(g, manifest, tool) {
  if (!g || !g.grants) return;
  const target = `${manifest.id}:${tool.name}`;
  for (const ui of g.grants.untrusted_inputs || []) {
    const blocked = ui.blocked_capability_crossings || [];
    const sources = ui.taint_sources || [];
    const services = new Set(
      blocked
        .map((b) => {
          const parts = b.split(":");
          return parts.length >= 2 ? parts[1] : null;
        })
        .filter(Boolean)
    );
    const arms = sources.length
      ? sources.includes(`connect_execute:${target}`)
      : services.has(manifest.id) && !blocked.includes(`connect_execute:${target}`);
    if (arms) {
      if (!SESSION_TAINT.has(ui.untrusted_input_ref)) {
        SESSION_TAINT.add(ui.untrusted_input_ref);
        // Persist across MCP server restarts; also refresh the grants cache
        // soon so a parallel process sees it.
        bridge("/agent/taint", "POST", {
          install_id: AGENT_INSTALL_ID,
          ref: ui.untrusted_input_ref,
        }).catch(() => {});
      }
    }
  }
}

// The single scoped execution path for agent-initiated calls (connect_execute
// and direct/pinned tools). Trigger pollers bypass this on purpose: they are
// Even's own reads, not agent actions.
// `account` is the caller's account id or label; omitted = the default.
async function callToolChecked(manifest, tool, args, account) {
  const g = await ensureGranted(manifest, tool);
  const acct = resolveAccount(manifest, account);
  markTaint(g, manifest, tool);
  recordToolCall(manifest, tool, args);
  return callTool(manifest, tool, args, { account: acct });
}

// Flight recorder at Even's MCP boundary: every connector call, for every
// provider, including ones with no gate hook or plugin of their own. Records
// the resolved <service>:<operation> target rather than the flat dispatcher
// name, so a replay shows which service was actually touched. Fire-and-forget;
// this server outlives the call, so nothing is lost and nothing is delayed.
function recordToolCall(manifest, tool, args) {
  if (!AGENT_RUN) return;
  let summary = "";
  try {
    summary = args && Object.keys(args).length ? JSON.stringify(args) : "";
  } catch {
    summary = "";
  }
  bridge("/recording/tool", "POST", {
    runId: AGENT_RUN,
    name: `connect:${manifest.id}:${tool.name}`,
    summary: summary.slice(0, 600),
    risky: String(tool.method || "GET").toUpperCase() === "DELETE",
  }).catch(() => {});
}

function tokenize(s) {
  return String(s || "")
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter((w) => w.length > 1);
}

// Lexical index: connector-level terms (name, id, category, aliases) weigh 3,
// tool name terms 4, description terms 1. Cheap, offline, and good enough
// until the catalog is large enough to justify a local embedding model.
function buildIndex() {
  return [...REGISTRY.entries()].map(([name, { manifest, tool }]) => {
    const weights = new Map();
    const add = (words, w) => {
      for (const word of words) weights.set(word, Math.max(weights.get(word) || 0, w));
    };
    add(tokenize(`${manifest.name} ${manifest.id} ${manifest.category} ${(manifest.aliases || []).join(" ")}`), 3);
    add(tokenize(tool.name), 4);
    add(tokenize(tool.description), 1);
    return { name, manifest, tool, weights };
  });
}

function searchTools(task, limit = SEARCH_LIMIT) {
  const words = tokenize(task);
  const scored = [];
  for (const entry of INDEX) {
    let score = 0;
    for (const w of words) {
      if (entry.weights.has(w)) score += entry.weights.get(w);
      else {
        // prefix credit: "email" matches "emails", "subscription" ~ "subscriptions"
        for (const [k, v] of entry.weights) {
          if (k.startsWith(w) || w.startsWith(k)) {
            score += v * 0.6;
            break;
          }
        }
      }
    }
    if (score > 0) scored.push({ score, entry });
  }
  scored.sort((a, b) => b.score - a.score);
  return scored.slice(0, limit).map(({ entry }) => entry);
}

// ---------------- pinned tools ----------------

function pinsFile() {
  return join(CONNECT_HOME, "pins.json");
}
function loadPins() {
  try {
    const p = JSON.parse(readFileSync(pinsFile(), "utf8"));
    return Array.isArray(p) ? p.filter((n) => REGISTRY.has(n)) : [];
  } catch {
    return [];
  }
}
let PINS = loadPins();
function savePins() {
  try {
    mkdirSync(CONNECT_HOME, { recursive: true });
    writeFileSync(pinsFile(), JSON.stringify(PINS, null, 2), { mode: 0o600 });
  } catch (e) {
    process.stderr.write(`even-connect: could not persist pins: ${e.message}\n`);
  }
}

// Every hook mutation lands here: reload manifests + hooks, drop pins whose
// tool vanished, tell the host the tool list moved, and nudge the Even UI so
// catalog badges refresh. The bridge ping is best effort; without a bridge
// the UI catches up on its next reload.
function afterHooksChanged() {
  rebuildRegistry();
  const kept = PINS.filter((n) => REGISTRY.has(n));
  if (kept.length !== PINS.length) {
    PINS = kept;
    savePins();
  }
  send({ jsonrpc: "2.0", method: "notifications/tools/list_changed" });
  bridge("/connect/hooks-changed", "POST", {}).catch(() => {});
}

// ---------------- meta tools ----------------

// Connected = the default account is connected (what a call without
// `account` would use).
async function connectedStatus(manifest) {
  return (await accountState(manifest, serviceAccounts(manifest).default)).connected;
}

function describeTool(name) {
  const { manifest, tool } = REGISTRY.get(name);
  return {
    tool: name,
    service: manifest.id,
    description: `[${manifest.name}] ${tool.description || tool.name}${tool._custom ? " (custom hook)" : ""}`,
    inputSchema: toolInputSchema(tool, manifest),
    ...(tool._custom ? { custom: true } : {}),
  };
}

// Services per connect_services answer.
const SERVICES_PAGE = 40;

const META_TOOLS = [
  {
    name: "connect_search",
    description:
      "Find Even Connect tools for a task across every connected and available service (Stripe, Cloudflare, Todoist, ...). Describe the task in plain words, e.g. 'send an email' or 'purge the CDN cache'. Returns matching tools with schemas and each service's connection status; call the winner with connect_execute.",
    inputSchema: {
      type: "object",
      properties: { task: { type: "string", description: "What you are trying to do." } },
      required: ["task"],
    },
    run: async (a) => {
      const hits = searchTools(a.task);
      if (!hits.length)
        return `No matching tools. Call connect_services() to see every available service, or the service may not have a connector yet.`;
      const out = [];
      for (const h of hits) {
        const connected = await connectedStatus(h.manifest);
        const sa = serviceAccounts(h.manifest);
        out.push({
          ...describeTool(h.name),
          connected,
          // Several accounts: say which exist, so the agent can pass `account`.
          ...(sa.accounts.length > 1
            ? { accounts: sa.accounts.map((a) => `${a.label} (${a.id})`), default_account: sa.default }
            : {}),
        });
      }
      return JSON.stringify(out, null, 2);
    },
  },
  {
    name: "connect_execute",
    description:
      "Execute an Even Connect tool by name (from connect_search or connect_services) with its arguments, e.g. connect_execute(tool: 'stripe_list_charges', arguments: {limit: 5}). A service can have several connected accounts: pass `account` (id or label, e.g. 'work@acme.com') to pick one; omit it for the default account.",
    inputSchema: {
      type: "object",
      properties: {
        tool: { type: "string", description: "Full tool name, e.g. stripe_list_charges." },
        arguments: { type: "object", description: "Arguments per the tool's schema." },
        account: {
          type: "string",
          description: "Which connected account of the service to use (account id or label). Omit for the default account.",
        },
      },
      required: ["tool"],
    },
    run: async (a) => {
      const entry = REGISTRY.get(a.tool);
      // Unresolvable dispatcher calls fail closed for everyone: an unknown
      // name is an error, never a pass-through.
      if (!entry) throw new Error(`unknown tool ${a.tool}; find tools with connect_search`);
      return callToolChecked(entry.manifest, entry.tool, a.arguments || {}, a.account);
    },
  },
  {
    name: "connect_services",
    description:
      "List every Even Connect service with connection status, category, and its tools. Connected services also list their accounts (id, label, connected) and which one is the default. Use to see what is available or what still needs connecting. There are many services: narrow with query or connected, or page with offset. When there is more, the last row says how to get it.",
    inputSchema: {
      type: "object",
      properties: {
        query: { type: "string", description: "Only services whose id, name or category contains this." },
        connected: { type: "boolean", description: "true: only the connected ones." },
        offset: { type: "number", description: "Skip this many (default 0)." },
        limit: { type: "number", description: `How many to return (default ${SERVICES_PAGE}, at most 200).` },
      },
    },
    run: async (a) => {
      const q = String(a.query || "").trim().toLowerCase();
      const offset = Math.max(0, Math.floor(Number(a.offset) || 0));
      const limit = Math.min(200, Math.max(1, Math.floor(Number(a.limit) || SERVICES_PAGE)));
      let list = MANIFESTS.filter((m) => !q || `${m.id} ${m.name} ${m.category || ""}`.toLowerCase().includes(q));
      let reports = null;
      if (a.connected) {
        // Even knows at once which services have an account; only those (and
        // any with a key in this environment) are worth asking about.
        const known = await bridge("/connect/accounts").then((r) => r.services, () => null);
        if (known) list = list.filter((m) => known[m.id] || neededNames(m).some((n) => localSecret(n.name, MAIN_ACCOUNT)));
        reports = await accountsReports(list);
        list = list.filter((m) => reports.get(m.id)?.accounts.some((x) => x.connected));
      }
      const page = list.slice(offset, offset + limit);
      reports ||= await accountsReports(page);
      const out = [];
      for (const m of page) {
        const hs = HOOK_STATUS.get(m.id);
        const acc = reports.get(m.id);
        out.push({
          service: m.id,
          name: m.name,
          category: m.category || "other",
          connected: Boolean(acc && acc.accounts.some((a) => a.connected)),
          ...(acc ? acc : {}),
          tools: m.tools.map((t) => `${m.id}_${t.name}`),
          ...(hs && hs.active.length ? { custom_tools: hs.active.map((n) => `${m.id}_${n}`) } : {}),
          ...(hs && hs.needs_review
            ? { hooks_need_review: true, hooks_review_hint: `connector moved ${hs.base_version || "?"} -> ${hs.current_version || "?"}; run connect_hook_review("${m.id}")` }
            : {}),
        });
      }
      // Hooks whose connector is gone entirely still deserve a row, so the
      // user can find and clean them up.
      for (const [svc, hs] of HOOK_STATUS) {
        if (hs.orphaned && !offset && !a.connected && (!q || svc.toLowerCase().includes(q)))
          out.push({ service: svc, name: svc, category: "custom-hooks", connected: false, orphaned_hooks: hs.stored });
      }
      const left = list.length - offset - limit;
      if (left > 0) out.push({ more: left, total: list.length, next: { offset: offset + limit } });
      return JSON.stringify(out, null, 2);
    },
  },
  {
    name: "connect_begin",
    description:
      "Start connecting a service (interactive). Even opens the service's API-key page in the browser and shows a secure key field; the key never passes through this chat. Returns the steps to walk the user through, and a handle for connect_status. Pass add_account: true to connect ANOTHER account of an already connected service (e.g. a second Gmail), or account to reconnect a specific one.",
    inputSchema: {
      type: "object",
      properties: {
        service: { type: "string", description: "Service id, e.g. stripe." },
        add_account: { type: "boolean", description: "Connect an additional account of this service." },
        account: { type: "string", description: "Reconnect this existing account (id or label)." },
        label: { type: "string", description: "Optional name for the account, e.g. 'Work'. Services that can report identity (Gmail, Stripe) name it automatically." },
      },
      required: ["service"],
    },
    run: async (a) => {
      const m = MANIFESTS.find((x) => x.id === a.service);
      if (!m) throw new Error(`unknown service ${a.service}; list them with connect_services`);
      // A scoped agent may only initiate connections for services it holds
      // targets on; anything else is an out-of-scope action.
      const svcScope = await grantedServices();
      if (svcScope && !svcScope.has(m.id)) {
        throw scopeDeny(`${m.id}:connect_begin`, `${m.id} is outside this agent's granted services; connect_begin refused`);
      }
      const add = a.add_account === true;
      const account = add ? undefined : a.account ? resolveAccount(m, a.account) : undefined;
      if (!add && !account && (await connectedStatus(m))) {
        const sa = serviceAccounts(m);
        return (
          `${m.name} is already connected (accounts: ${sa.accounts.map((x) => `${x.label} (${x.id})`).join(", ")}; default ${sa.default}). ` +
          `To connect another account, call connect_begin({service: "${m.id}", add_account: true}).`
        );
      }
      const guide = m.key_guide || {};
      const steps = (guide.steps || []).map((s, i) => `${i + 1}. ${s}`).join("\n");
      try {
        const body = { service: m.id };
        if (add) body.add_account = true;
        if (account) body.account = account;
        if (a.label) body.label = String(a.label);
        const r = await bridge("/connect/begin", "POST", body);
        return (
          `Connecting ${m.name}${add ? " (an additional account)" : account ? ` (account ${account})` : ""}. Even opened ${guide.url || "the service"} in the browser and is showing a secure key field (the user pastes the key THERE, never into this chat).\n` +
          `Walk the user through:\n${steps}\n` +
          `Then poll connect_status with handle "${r.handle}".`
        );
      } catch {
        return (
          `The Even app is not reachable. Keys are stored in the OS keychain through Even, so the best path is: ask the user to open Even, then call connect_begin again.\n` +
          `The manual path for ${m.name} without Even:\n` +
          (guide.url ? `Get a key at ${guide.url}\n` : "") +
          (steps ? `${steps}\n` : "") +
          `Then set ${m.auth.secret} as an env var for this agent, and verify with connect_execute.`
        );
      }
    },
  },
  {
    name: "connect_status",
    description:
      "With a handle: check a pending connect_begin (pending, verifying, verified, saved = key stored but not checked, failed with the reason, cancelled = the user closed it, do not start it again unless they ask, or expired). Without a handle: list the connected accounts of every service (or of `service`), with ids, labels, and which account is the default.",
    inputSchema: {
      type: "object",
      properties: {
        handle: { type: "string", description: "Handle from connect_begin." },
        service: { type: "string", description: "Limit the account listing to one service id." },
      },
    },
    run: async (a) => {
      if (a.handle) {
        const r = await bridge("/connect/status", "POST", { handle: a.handle });
        const m = r.service && MANIFESTS.find((x) => x.id === r.service);
        const acc = m ? await accountsReport(m) : null;
        return JSON.stringify(acc ? { ...r, ...acc } : r);
      }
      const list = a.service ? MANIFESTS.filter((x) => x.id === a.service) : MANIFESTS;
      if (a.service && !list.length) throw new Error(`unknown service ${a.service}; list them with connect_services`);
      const out = [];
      for (const m of list) {
        const acc = await accountsReport(m);
        if (acc) out.push({ service: m.id, name: m.name, ...acc });
      }
      if (!out.length) return a.service ? `${a.service} has no connected accounts.` : "No services connected.";
      return JSON.stringify(out, null, 2);
    },
  },
  {
    name: "connect_events",
    description:
      "Recent events from connected services' polling triggers (new pipeline, new issue, ...), newest last. Pass `since` (ISO timestamp) to only see newer events.",
    inputSchema: {
      type: "object",
      properties: {
        since: { type: "string", description: "ISO timestamp; only events after this." },
        limit: { type: "integer", description: "Max events (default 50)." },
      },
    },
    run: async (a) => {
      // Events span every connected service; a scoped agent only sees the
      // services it holds targets on.
      const svcScope = await grantedServices();
      let lines = [];
      try {
        lines = readFileSync(eventsPath(), "utf8").split("\n").filter(Boolean);
      } catch {
        return "No events yet. Triggers poll only connected services that declare them.";
      }
      let events = lines.map((l) => JSON.parse(l));
      if (svcScope) events = events.filter((e) => svcScope.has(e.service));
      if (a.since) events = events.filter((e) => e.at > a.since);
      events = events.slice(-(a.limit || 50));
      return events.length ? JSON.stringify(events, null, 2) : "No matching events.";
    },
  },
  {
    name: "connect_pin",
    description:
      "Pin or unpin an Even Connect tool as a first-class tool on this server (set pinned=false to unpin). Pin tools you use repeatedly so they get full schemas without searching.",
    inputSchema: {
      type: "object",
      properties: {
        tool: { type: "string", description: "Full tool name, e.g. stripe_list_charges." },
        pinned: { type: "boolean", description: "Default true; false unpins." },
      },
      required: ["tool"],
    },
    run: async (a) => {
      if (!REGISTRY.has(a.tool)) throw new Error(`unknown tool ${a.tool}`);
      const want = a.pinned !== false;
      // Pinning within a scoped run must respect the same target scope as
      // executing (unpinning only shrinks surface, so it stays free).
      if (want) {
        const entry = REGISTRY.get(a.tool);
        await ensureGranted(entry.manifest, entry.tool);
      }
      const has = PINS.includes(a.tool);
      if (want && !has) PINS.push(a.tool);
      if (!want && has) PINS = PINS.filter((t) => t !== a.tool);
      savePins();
      send({ jsonrpc: "2.0", method: "notifications/tools/list_changed" });
      return `${a.tool} ${want ? "pinned" : "unpinned"}; tool list updated.`;
    },
  },
  {
    name: "connect_hook_add",
    description:
      "Add a custom tool (a hook) to an existing Even Connect service, for an endpoint the connector does not cover yet, e.g. a missing create_playlist on youtube. The hook is saved locally with the connector version it was written against, survives connector updates, and is immediately callable via connect_execute as <service>_<name>. Hooks cannot shadow shipped tools, change the base URL, or touch auth. Pass replace=true to update an existing hook of the same name.",
    inputSchema: {
      type: "object",
      properties: {
        service: { type: "string", description: "Existing service id, e.g. youtube." },
        tool: {
          type: "object",
          description:
            "Tool spec, same shape as a connector tool: { name, description, method (GET/POST/PUT/PATCH/DELETE), path (/v1/..., may contain {param} slots), params: { <name>: { type, description, in: path|query|body } }, required: [..], body: json|form, headers?, scopes? (OAuth scopes this endpoint needs, informational) }.",
          properties: {
            name: { type: "string" },
            description: { type: "string" },
            method: { type: "string" },
            path: { type: "string" },
            params: { type: "object" },
            required: { type: "array", items: { type: "string" } },
            body: { type: "string" },
            headers: { type: "object" },
            scopes: { type: "array", items: { type: "string" } },
          },
          required: ["name", "description", "method", "path"],
        },
        replace: { type: "boolean", description: "Update the existing hook of this name." },
      },
      required: ["service", "tool"],
    },
    run: async (a) => {
      const m = MANIFESTS.find((x) => x.id === a.service);
      if (!m) throw new Error(`unknown service ${a.service}; list them with connect_services`);
      // Scoped agents may only extend services they hold targets on, same
      // rule as connect_begin.
      const svcScope = await grantedServices();
      if (svcScope && !svcScope.has(m.id))
        throw scopeDeny(`${m.id}:hook_add`, `${m.id} is outside this agent's granted services; hook add refused`);
      const t = a.tool || {};
      const problem = validateHookTool(m, t);
      if (problem) throw new Error(`invalid hook: ${problem}`);
      if (m.tools.some((x) => x.name === t.name && !x._custom))
        throw new Error(`${a.service} already ships a tool named ${t.name}; hooks cannot shadow shipped tools`);
      const file = loadHooksFile();
      const entry = (file.services[a.service] ||= { base_version: m.version ?? null, tools: [] });
      if (!Array.isArray(entry.tools)) entry.tools = [];
      const idx = entry.tools.findIndex((x) => x?.name === t.name);
      if (idx >= 0 && a.replace !== true)
        throw new Error(`hook ${t.name} already exists on ${a.service}; pass replace=true to update it`);
      const clean = pick(t, HOOK_TOOL_FIELDS);
      clean.added_at = new Date().toISOString();
      clean.added_against = m.version ?? null;
      if (idx >= 0) entry.tools[idx] = clean;
      else entry.tools.push(clean);
      saveHooksFile(file);
      afterHooksChanged();
      const full = `${a.service}_${t.name}`;
      const scopes =
        Array.isArray(t.scopes) && t.scopes.length
          ? ` It declares scopes [${t.scopes.join(", ")}]: if calls fail with 401/403, the stored credential lacks them; reconnect with connect_begin("${a.service}") using a key/token that has those scopes.`
          : "";
      return (
        `Custom hook ${full} saved (${t.method} ${t.path}) against ${m.name} v${m.version ?? "?"}. ` +
        `It is callable now with connect_execute, findable via connect_search, and survives connector updates until dropped in connect_hook_review.${scopes}`
      );
    },
  },
  {
    name: "connect_hook_remove",
    description: "Remove a custom hook from a service by tool name (the short name, not the <service>_ prefixed one).",
    inputSchema: {
      type: "object",
      properties: {
        service: { type: "string", description: "Service id the hook was added to." },
        tool: { type: "string", description: "Hook name, e.g. create_playlist." },
      },
      required: ["service", "tool"],
    },
    run: async (a) => {
      const file = loadHooksFile();
      const entry = file.services[a.service];
      if (!entry || !(entry.tools || []).some((t) => t?.name === a.tool))
        throw new Error(`no custom hook ${a.tool} on ${a.service}; see connect_hook_review`);
      entry.tools = entry.tools.filter((t) => t?.name !== a.tool);
      if (!entry.tools.length) delete file.services[a.service];
      saveHooksFile(file);
      afterHooksChanged();
      return `Custom hook ${a.service}_${a.tool} removed.`;
    },
  },
  {
    name: "connect_hook_review",
    description:
      "Review custom hooks. Without arguments: report every service's hooks with status (active, superseded because the connector now ships a tool of that name, invalid, or orphaned because the connector is gone) and whether a connector update needs review. With service and accept=true: merge after an update, keeping the remaining hooks and re-stamping them against the connector's current version; superseded hooks are dropped in the merge (the shipped tool wins), and any names in `drop` are removed too.",
    inputSchema: {
      type: "object",
      properties: {
        service: { type: "string", description: "Limit to one service, required with accept." },
        accept: { type: "boolean", description: "Merge: keep remaining hooks, re-stamp to the current connector version." },
        drop: { type: "array", items: { type: "string" }, description: "Hook names to remove during the merge." },
      },
    },
    run: async (a) => {
      if (a.accept) {
        if (!a.service) throw new Error("accept needs a service");
        const m = MANIFESTS.find((x) => x.id === a.service);
        const file = loadHooksFile();
        const entry = file.services[a.service];
        if (!entry) throw new Error(`no custom hooks on ${a.service}`);
        if (!m)
          throw new Error(
            `${a.service} has no installed connector; its hooks are orphaned. Remove them with connect_hook_remove or reinstall the connector.`,
          );
        const svcScope = await grantedServices();
        if (svcScope && !svcScope.has(m.id))
          throw scopeDeny(`${m.id}:hook_review`, `${m.id} is outside this agent's granted services; merge refused`);
        const st = HOOK_STATUS.get(a.service);
        const drop = new Set([...(a.drop || []), ...((st && st.superseded) || [])]);
        const dropped = (entry.tools || []).filter((t) => drop.has(t?.name)).map((t) => t.name);
        entry.tools = (entry.tools || []).filter((t) => !drop.has(t?.name));
        entry.base_version = m.version ?? null;
        if (!entry.tools.length) delete file.services[a.service];
        saveHooksFile(file);
        afterHooksChanged();
        const keptNames = (HOOK_STATUS.get(a.service)?.active || []).map((n) => `${a.service}_${n}`);
        return (
          `Merged ${a.service} hooks onto ${m.name} v${m.version ?? "?"}. ` +
          (dropped.length ? `Dropped: ${dropped.join(", ")}. ` : "") +
          (keptNames.length ? `Kept: ${keptNames.join(", ")}.` : "No hooks remain.")
        );
      }
      const report = [];
      for (const [svc, st] of HOOK_STATUS) {
        if (a.service && svc !== a.service) continue;
        report.push({ service: svc, ...st });
      }
      if (!report.length) return a.service ? `No custom hooks on ${a.service}.` : "No custom hooks saved.";
      return JSON.stringify(report, null, 2);
    },
  },
];

// ---------------- triggers: device-side polling ----------------
// A trigger is a cheap GET whose cursor value changing means "something
// happened" (new pipeline, new issue). Polled only for CONNECTED services,
// entirely on-device; events land in ~/.even/connect/events.jsonl and agents
// read them with connect_events. Disable with EVEN_CONNECT_TRIGGERS=0.
// EVEN_CONNECT_TRIGGER_MIN lowers the interval floor for tests only.

const TRIGGERS_ENABLED = process.env.EVEN_CONNECT_TRIGGERS !== "0";
const TRIGGER_MIN_S = Number(process.env.EVEN_CONNECT_TRIGGER_MIN || 60);
const EVENTS_MAX = 1000;

function triggerStatePath() {
  return join(CONNECT_HOME, "triggers.json");
}
function eventsPath() {
  return join(CONNECT_HOME, "events.jsonl");
}
function loadTriggerState() {
  try {
    return JSON.parse(readFileSync(triggerStatePath(), "utf8"));
  } catch {
    return {};
  }
}
function saveTriggerState(state) {
  try {
    mkdirSync(CONNECT_HOME, { recursive: true });
    writeFileSync(triggerStatePath(), JSON.stringify(state, null, 2), { mode: 0o600 });
  } catch {
    /* best effort */
  }
}

function dotPath(obj, path) {
  let cur = obj;
  for (const part of String(path).split(".")) {
    if (cur == null) return undefined;
    cur = cur[/^\d+$/.test(part) ? Number(part) : part];
  }
  return cur;
}

function appendEvent(event) {
  try {
    mkdirSync(CONNECT_HOME, { recursive: true });
    let lines = [];
    try {
      lines = readFileSync(eventsPath(), "utf8").split("\n").filter(Boolean);
    } catch {
      /* first event */
    }
    lines.push(JSON.stringify(event));
    if (lines.length > EVENTS_MAX) lines = lines.slice(-EVENTS_MAX);
    writeFileSync(eventsPath(), lines.join("\n") + "\n", { mode: 0o600 });
  } catch {
    /* best effort */
  }
}

// Where a trigger's cursor stands now, or undefined.
async function readCursor(manifest, trigger, parts, hosts = null) {
  if (!baseAllowed(parts.base)) return undefined;
  let triggerPath = trigger.path;
  for (const c of authCredentials(manifest)) {
    if ((c.in || "header") === "path" && c.path_token) {
      const value = parts.values[c.secret];
      if (value !== undefined)
        triggerPath = triggerPath.replaceAll(`{${c.path_token}}`, encodeURIComponent(renderCred(c, value)));
    }
  }
  const url = new URL(parts.base.replace(/\/$/, "") + triggerPath);
  if (hosts && !hosts.includes(url.host)) return undefined;
  for (const [k, v] of Object.entries(trigger.params || {})) url.searchParams.set(k, String(v));
  const headers = { ...(manifest.headers || {}) };
  applyAuth(headers, url, manifest, parts);
  const res = await fetchSafely(url, { headers, signal: AbortSignal.timeout(60_000) });
  if (!res.ok) return undefined; // transient upstream trouble: try next tick
  return dotPath(await res.json(), trigger.cursor.path);
}

async function pollTrigger(manifest, trigger, state) {
  const account = serviceAccounts(manifest).default;
  const at = await accountState(manifest, account);
  if (!at.connected) return; // not connected: no polling, no cost
  const key = `${manifest.id}_${trigger.name}`;
  let cursor;
  try {
    cursor = at.local
      ? await readCursor(manifest, trigger, partsFrom(manifest, account, (n) => localSecret(n, account)))
      : (await bridge("/connect/poll", "POST", { runId: process.env.EVEN_AGENT_RUN || "", service: manifest.id, trigger: trigger.name, account })).cursor;
  } catch {
    return;
  }
  if (cursor === undefined || cursor === null) return;
  const prev = state[key]?.cursor;
  state[key] = { cursor, at: new Date().toISOString() };
  saveTriggerState(state);
  // First observation just sets the baseline; only a CHANGE is an event.
  if (prev !== undefined && String(prev) !== String(cursor)) {
    appendEvent({
      at: new Date().toISOString(),
      service: manifest.id,
      trigger: trigger.name,
      description: trigger.description,
      cursor: String(cursor).slice(0, 200),
    });
  }
}

function startTriggerPollers() {
  if (!TRIGGERS_ENABLED) return;
  const state = loadTriggerState();
  for (const m of MANIFESTS) {
    for (const trigger of m.triggers || []) {
      const interval = Math.max(TRIGGER_MIN_S, Number(trigger.interval_seconds) || 300) * 1000;
      const timer = setInterval(() => void pollTrigger(m, trigger, state), interval);
      timer.unref?.(); // never keep the process alive just to poll
    }
  }
}
if (!ENGINE) startTriggerPollers();

// ---------------- exposed tool list ----------------

// The injected account selector on a first-class tool. A tool that already
// has its own `account` param (razorpay, salesflare) gets `even_account`.
function accountArgName(tool) {
  return tool.params && Object.prototype.hasOwnProperty.call(tool.params, "account") ? "even_account" : "account";
}

function directTool(name) {
  const { manifest, tool } = REGISTRY.get(name);
  const key = accountArgName(tool);
  const schema = toolInputSchema(tool, manifest);
  schema.properties = {
    ...schema.properties,
    [key]: {
      type: "string",
      description: `Which connected ${manifest.name} account to use (account id or label). Omit for the default account.`,
    },
  };
  return {
    name,
    description: `[${manifest.name}] ${tool.description || tool.name}${tool._custom ? " (custom hook)" : ""}`,
    inputSchema: schema,
    run: (args) => {
      const { [key]: account, ...rest } = args || {};
      return callToolChecked(manifest, tool, rest, account);
    },
  };
}

function exposedTools() {
  if (MODE === "direct") return [...REGISTRY.keys()].map(directTool);
  return [...META_TOOLS, ...PINS.map(directTool)];
}

// ---------------- MCP wiring ----------------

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
      capabilities: { tools: { listChanged: true } },
      serverInfo: { name: "even-connect", version: "0.3.0" },
    });
  } else if (method === "notifications/initialized" || method === "notifications/cancelled") {
    /* notification: no response */
  } else if (method === "ping") {
    reply(id, {});
  } else if (method === "tools/list") {
    reply(id, {
      tools: exposedTools().map(({ name, description, inputSchema }) => ({
        name,
        description,
        inputSchema,
      })),
    });
  } else if (method === "tools/call") {
    const t = exposedTools().find((x) => x.name === params?.name);
    if (!t) return replyErr(id, -32602, `unknown tool ${params?.name}`);
    // connect_execute is a dispatcher: check the service tool it runs, so
    // "send email" is told apart from "read invoices".
    const a0 = params.arguments || {};
    const guardName = t.name === "connect_execute" && typeof a0.tool === "string" ? a0.tool : t.name;
    const refused = await helperGuard("even-connect", guardName, a0);
    if (refused) return reply(id, { content: [{ type: "text", text: `error: ${refused}` }], isError: true });
    try {
      const text = await t.run(params.arguments || {});
      reply(id, { content: [{ type: "text", text }] });
    } catch (e) {
      reply(id, { content: [{ type: "text", text: `error: ${e.message}` }], isError: true });
    }
  } else if (id !== undefined) {
    replyErr(id, -32601, `method not found: ${method}`);
  }
}

// ---------------- engine (tests only) ----------------

// `ENGINE`: { op: "call" | "poll", manifest, tool | trigger, args, account,
// values: { name: value }, hosts }, or { op: "plan", now, said, jobs } for the
// requests this file would send, none of which are sent. Even does not use this:
// it makes these calls itself (connect_call.rs).
async function planned({ now, said, jobs }) {
  Date.now = () => now;
  globalThis.fetch = async () => ({ ok: true, status: 200, json: async () => said });
  const plans = [];
  for (const { manifest, values, calls } of jobs) {
    const parts = partsFrom(manifest, "main", (n) => values[n] || null);
    for (const c of calls) {
      const tool = manifest.tools.find((t) => t.name === c.tool);
      try {
        const { url, headers, body } = await buildRequest(manifest, tool, c.args, parts);
        plans.push({ method: tool.method, url: url.href, headers: Object.fromEntries(Object.entries(headers).map(([k, v]) => [k.toLowerCase(), String(v)])), body });
      } catch (e) {
        plans.push({ error: e.message });
      }
    }
  }
  return { plans };
}

async function runEngine(req) {
  if (req.op === "plan") return planned(req);
  const problem = validateManifest(req.manifest);
  if (problem) throw new Error(`bad connector: ${problem}`);
  const manifest = req.manifest;
  mergeHooks([manifest]);
  const parts = partsFrom(manifest, req.account, (n) => req.values[n] || null);
  if (req.op === "poll") {
    const trigger = (manifest.triggers || []).find((t) => t.name === req.trigger);
    if (!trigger) throw new Error(`unknown trigger ${req.trigger}`);
    const cursor = await readCursor(manifest, trigger, parts, req.hosts);
    return { cursor: cursor === undefined || cursor === null ? null : redactAll(String(cursor).slice(0, 200), parts) };
  }
  const tool = (manifest.tools || []).find((t) => t.name === req.tool);
  if (!tool) throw new Error(`unknown tool ${req.tool}`);
  return performCall(manifest, tool, req.args || {}, parts, req.hosts);
}

if (ENGINE) {
  let out;
  try {
    out = { ok: true, ...(await runEngine(ENGINE)) };
  } catch (e) {
    out = { ok: false, error: redactAll(e.message, { values: ENGINE.values }) };
  }
  // Even reads the last line; wait for it to be written before ending.
  process.stdout.write("\n" + JSON.stringify(out) + "\n", () => process.exit(0));
}

function listen() {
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
}
if (!ENGINE) listen();
