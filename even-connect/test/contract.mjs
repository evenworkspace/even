#!/usr/bin/env node
// Contract tests for the top-50 connectors (even-connect/tools/top50.mjs).
//
// For every tool of every selected connector, the REAL runtime (direct mode,
// same buildRequest path production uses) is pointed at a local HTTP server
// with fixture secrets in env, then the arriving request is checked against
// what the manifest declares:
//   - method matches
//   - path placeholders substituted from fixture args (and every placeholder
//     is covered by a declared path param / auth path_token: dead-placeholder
//     check)
//   - auth material lands where the auth block says (header name, query key,
//     body field, basic user:pass, secret-in-path), with the exact fixture
//     secret rendered through the declared format
//   - query and body params serialize as declared (json vs form, spread body
//     params merged at the root, connect_params auto-injected when omitted)
//
// No network beyond localhost, no clock dependence. Exit 0 only on 50/50.
//
// Run:  node even-connect/test/contract.mjs [--json <path>] [--quiet]

import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, rmSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { pickTop50, CONNECTORS_DIR } from "../tools/top50.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const RUNTIME = join(HERE, "..", "runtime", "even-connect.mjs");
const QUIET = process.argv.includes("--quiet");
const jsonFlag = process.argv.indexOf("--json");
const JSON_OUT = jsonFlag >= 0 ? process.argv[jsonFlag + 1] : null;

// ---------- fixture material ----------

// Same derivation the runtime uses for connect_param vault names.
const cpSecretName = (id, param) =>
  id.replace(/[^a-zA-Z0-9]/g, "_").toUpperCase() + "_" + param.toUpperCase();

const secretValue = (name) => `fx-secret-${name.toLowerCase().replace(/_/g, "-")}`;
const cpValue = (name) => `cp-${name.replace(/_/g, "-")}`;

function credentials(manifest) {
  const a = manifest.auth || {};
  if ((a.kind === "multi" || a.kind === "signed") && Array.isArray(a.credentials)) return a.credentials;
  return [{
    secret: a.secret, in: a.in || "header", header: a.header, query: a.query,
    body: a.body, path_token: a.path_token, format: a.format,
  }];
}

const renderCred = (cred, value) => (cred.format || "{secret}").replaceAll("{secret}", value);

// Deterministic fixture value for a declared param.
function fixtureValue(name, spec, loc) {
  const t = spec.type || "string";
  if (spec.spread && t === "object") return { fx_alpha: "spread-a", fx_beta: 2 };
  if (t === "integer") return 7;
  if (t === "number") return 3.5;
  if (t === "boolean") return true;
  if (t === "array") return ["fx-one", "fx-two"];
  if (t === "object") return { fx_key: "fx-val" };
  const safe = name.replace(/[^a-zA-Z0-9]/g, "").toLowerCase() || "p";
  return loc === "path" ? `seg-${safe}` : `v-${safe}`;
}

// ---------- expected request, computed from the manifest declaration ----------

function computeExpected(manifest, tool, seededArgs, secretVals) {
  let path = tool.path;
  const query = new Map();
  const bodyObj = {};
  for (const [key, spec] of Object.entries(tool.params || {})) {
    const value = seededArgs[key];
    if (value === undefined || value === null) continue;
    const loc = spec.in || (tool.method === "GET" ? "query" : "body");
    if (loc === "path") {
      path = path.replaceAll(`{${key}}`, String(value).split("/").map(encodeURIComponent).join("/"));
    } else if (loc === "query") query.set(key, String(value));
    else if (spec.spread && value && typeof value === "object" && !Array.isArray(value)) Object.assign(bodyObj, value);
    else bodyObj[key] = value;
  }

  const headers = {}; // header name (lowercase) -> exact expected value
  const a = manifest.auth || {};
  if (a.kind === "basic") {
    const user = secretVals[`${a.secret}_USER`];
    const pass = secretVals[a.secret];
    headers[(a.header || "Authorization").toLowerCase()] =
      "Basic " + Buffer.from(`${user}:${pass}`, "utf8").toString("base64");
  } else {
    for (const c of credentials(manifest)) {
      const value = secretVals[c.secret];
      const loc = c.in || "header";
      if (loc === "header") headers[(c.header || "Authorization").toLowerCase()] = renderCred(c, value);
      else if (loc === "query") query.set(c.query || "key", renderCred(c, value));
      else if (loc === "path" && c.path_token)
        path = path.replaceAll(`{${c.path_token}}`, encodeURIComponent(renderCred(c, value)));
      else if (loc === "body" && c.body) bodyObj[c.body] = renderCred(c, value);
    }
  }
  return { path, query, bodyObj, headers };
}

// Dead-placeholder check: every {token} in the path must be a declared
// in=path param or the auth block's path_token.
function uncoveredPlaceholders(manifest, tool) {
  const tokens = [...tool.path.matchAll(/\{([a-zA-Z0-9_]+)\}/g)].map((m) => m[1]);
  const pathTokens = new Set(
    credentials(manifest).filter((c) => (c.in || "header") === "path" && c.path_token).map((c) => c.path_token),
  );
  return tokens.filter((tk) => {
    if (pathTokens.has(tk)) return false;
    const spec = (tool.params || {})[tk];
    if (!spec) return true;
    const loc = spec.in || (tool.method === "GET" ? "query" : "body");
    return loc !== "path";
  });
}

// ---------- pick + stage manifests ----------

const selection = pickTop50();
if (selection.ids.length !== 50) {
  console.error(`top50 resolved ${selection.ids.length} connectors, expected 50`);
  process.exit(1);
}
const manifests = selection.ids.map((id) =>
  JSON.parse(readFileSync(join(CONNECTORS_DIR, `${id}.json`), "utf8")),
);

// ---------- local fixture server: records every request ----------

let recorded = [];
const server = createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    recorded.push({ method: req.method, url: req.url, headers: req.headers, body });
    res.setHeader("Content-Type", "application/json");
    res.end(JSON.stringify({ ok: true, fixture: true }));
  });
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const LOCAL = `http://127.0.0.1:${server.address().port}`;

// ---------- temp connector dir + fixture env ----------

const dir = mkdtempSync(join(tmpdir(), "even-connect-contract-"));
const home = mkdtempSync(join(tmpdir(), "even-connect-contract-home-"));
const env = {
  ...process.env,
  EVEN_CONNECT_DIRS: dir,
  EVEN_CONNECT_HOME: home,
  EVEN_CONNECT_MODE: "direct",
  EVEN_CONNECT_TRIGGERS: "0",
  EVEN_BROWSER_URL: "",
  EVEN_BROWSER_TOKEN: "",
};
const secretValsById = new Map(); // connector id -> { SECRET_NAME: fixture value }
for (const m of manifests) {
  const staged = { ...m };
  const vals = {};
  for (const c of credentials(m)) vals[c.secret] = secretValue(c.secret);
  if (m.auth?.kind === "basic") vals[`${m.auth.secret}_USER`] = secretValue(`${m.auth.secret}_USER`);
  // Per-instance services get their base from the vault; everything else gets
  // the manifest base swapped for the fixture server. A vault name can only
  // hold ONE value, so when base_url_secret doubles as a credential (algolia)
  // the URL wins, exactly as it would in production.
  if (m.base_url_secret) vals[m.base_url_secret] = LOCAL;
  else staged.base_url = LOCAL;
  Object.assign(env, vals);
  for (const cp of m.connect_params || []) env[cpSecretName(m.id, cp.name)] = cpValue(cp.name);
  secretValsById.set(m.id, vals);
  writeFileSync(join(dir, `${m.id}.json`), JSON.stringify(staged));
}

// ---------- runtime child (real buildRequest path) ----------

const child = spawn(process.execPath, [RUNTIME], { env, stdio: ["pipe", "pipe", "inherit"] });
const pending = new Map();
let nextId = 1;
let stdoutBuf = "";
child.stdout.setEncoding("utf8");
child.stdout.on("data", (chunk) => {
  stdoutBuf += chunk;
  let i;
  while ((i = stdoutBuf.indexOf("\n")) >= 0) {
    const line = stdoutBuf.slice(0, i).trim();
    stdoutBuf = stdoutBuf.slice(i + 1);
    if (!line) continue;
    let msg;
    try { msg = JSON.parse(line); } catch { continue; }
    if (msg.id === undefined) continue;
    pending.get(msg.id)?.(msg);
    pending.delete(msg.id);
  }
});
function rpc(method, params) {
  const id = nextId++;
  const p = new Promise((resolve, reject) => {
    pending.set(id, resolve);
    setTimeout(() => reject(new Error(`timeout waiting for ${method}`)), 15000).unref?.();
  });
  child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
  return p;
}

await rpc("initialize", { protocolVersion: "2025-06-18" });

// ---------- drive every tool ----------

function deepEqual(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

const results = [];
let totalChecks = 0;
let totalFailed = 0;

for (const m of manifests) {
  const failures = [];
  let toolsPassed = 0;
  const covered = new Set((m.connect_params || []).map((cp) => cp.name));

  for (const tool of m.tools) {
    const toolFailures = [];
    const fail = (kind, detail) => toolFailures.push(`${m.id}.${tool.name}: ${kind}${detail ? ` (${detail})` : ""}`);

    // Static: dead placeholders.
    const dead = uncoveredPlaceholders(m, tool);
    if (dead.length) fail("dead path placeholder", dead.map((d) => `{${d}}`).join(" "));

    // Fixture args: every declared param EXCEPT ones covered by
    // connect_params, which are omitted to prove the runtime injects the
    // stored value on its own.
    const args = {};
    for (const [key, spec] of Object.entries(tool.params || {})) {
      if (covered.has(key)) continue;
      const loc = spec.in || (tool.method === "GET" ? "query" : "body");
      args[key] = fixtureValue(key, spec, loc);
    }
    const seeded = {};
    for (const cp of m.connect_params || []) seeded[cp.name] = cpValue(cp.name);
    Object.assign(seeded, args);

    const expected = computeExpected(m, tool, seeded, secretValsById.get(m.id));

    if (!dead.length) {
      recorded = [];
      let call;
      try {
        call = await rpc("tools/call", { name: `${m.id}_${tool.name}`, arguments: args });
      } catch (e) {
        call = { error: { message: e.message } };
      }
      const text = call.result?.content?.[0]?.text ?? call.error?.message ?? "";
      if (call.error || call.result?.isError) {
        fail("call errored", String(text).slice(0, 160));
      } else if (recorded.length !== 1) {
        fail("request count", `expected 1 request, saw ${recorded.length}`);
      } else {
        const got = recorded[0];
        const gotUrl = new URL(got.url, LOCAL);

        if (got.method !== tool.method) fail("method", `${got.method} != ${tool.method}`);
        if (gotUrl.pathname !== expected.path)
          fail("path", `${gotUrl.pathname} != ${expected.path}`);

        for (const [k, v] of expected.query) {
          if (gotUrl.searchParams.get(k) !== v)
            fail("query param", `${k}=${gotUrl.searchParams.get(k)} != ${v}`);
        }
        for (const k of gotUrl.searchParams.keys()) {
          if (!expected.query.has(k)) fail("unexpected query param", k);
        }

        for (const [h, v] of Object.entries(expected.headers)) {
          if (got.headers[h] !== v) fail("auth header", `${h}: ${got.headers[h] ?? "(absent)"} != ${v}`);
        }

        const wantBody = Object.keys(expected.bodyObj).length > 0;
        if (!wantBody) {
          if (got.body) fail("unexpected body", got.body.slice(0, 120));
        } else if ((tool.body || "json") === "form") {
          const ct = got.headers["content-type"] || "";
          if (!ct.includes("application/x-www-form-urlencoded")) fail("content-type", ct);
          const gotForm = Object.fromEntries(new URLSearchParams(got.body));
          const wantForm = Object.fromEntries(
            Object.entries(expected.bodyObj).map(([k, v]) => [k, String(v)]),
          );
          if (!deepEqual(gotForm, wantForm))
            fail("form body", `${JSON.stringify(gotForm)} != ${JSON.stringify(wantForm)}`);
        } else {
          const ct = got.headers["content-type"] || "";
          if (!ct.includes("application/json")) fail("content-type", ct);
          let gotJson;
          try { gotJson = JSON.parse(got.body); } catch { gotJson = undefined; }
          if (!deepEqual(gotJson, expected.bodyObj))
            fail("json body", `${got.body.slice(0, 160)} != ${JSON.stringify(expected.bodyObj).slice(0, 160)}`);
        }
      }
    }

    totalChecks++;
    if (toolFailures.length) {
      totalFailed++;
      failures.push(...toolFailures);
      if (!QUIET) for (const f of toolFailures) console.log(`FAIL  ${f}`);
    } else {
      toolsPassed++;
    }
  }

  results.push({
    id: m.id,
    name: m.name,
    tools: m.tools.length,
    passed: toolsPassed,
    failed: m.tools.length - toolsPassed,
    failures,
  });
  if (!QUIET)
    console.log(
      `${failures.length ? "FAIL" : "PASS"}  ${m.id} (${toolsPassed}/${m.tools.length} tools)`,
    );
}

child.kill();
server.close();
rmSync(dir, { recursive: true, force: true });
rmSync(home, { recursive: true, force: true });

const failedConnectors = results.filter((r) => r.failed > 0).length;
const summary = {
  tested: results.length,
  connectors_passed: results.length - failedConnectors,
  tools_total: totalChecks,
  tools_failed: totalFailed,
  per_connector: results,
};
if (JSON_OUT) writeFileSync(JSON_OUT, JSON.stringify(summary, null, 2) + "\n");

console.log(
  `\ncontract: ${summary.connectors_passed}/${summary.tested} connectors, ` +
    `${totalChecks - totalFailed}/${totalChecks} tools pass`,
);
process.exit(totalFailed ? 1 : 0);
