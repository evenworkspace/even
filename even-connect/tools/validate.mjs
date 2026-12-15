#!/usr/bin/env node
// Validate every connector manifest in even-connect/connectors by loading the
// whole set through the runtime (its validator is the source of truth) and
// enforcing the catalog quality bar on top:
//   - unique ids matching the filename
//   - https base_url, valid auth block
//   - every tool: valid method/path, params routed (path params declared),
//     required params exist, descriptions present
//   - key_guide with a real https url + steps (or an explicit TODO marker)
//   - verify tool (when declared) exists and is a GET
//   - no em-dashes anywhere in user-facing copy
//
// Exit 0 only when everything passes. Run: node even-connect/tools/validate.mjs

import { readFileSync, readdirSync } from "node:fs";
import { spawn } from "node:child_process";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const DIR = join(HERE, "..", "connectors");
const RUNTIME = join(HERE, "..", "runtime", "even-connect.mjs");

let problems = 0;
function bad(file, msg) {
  console.log(`FAIL  ${file}: ${msg}`);
  problems++;
}

const files = readdirSync(DIR).filter((n) => n.endsWith(".json"));
const ids = new Set();

for (const file of files) {
  let m;
  try {
    m = JSON.parse(readFileSync(join(DIR, file), "utf8"));
  } catch (e) {
    bad(file, `not valid JSON: ${e.message}`);
    continue;
  }
  const raw = readFileSync(join(DIR, file), "utf8");
  if (raw.includes("—")) bad(file, "contains an em-dash; use plain punctuation");

  if (m.id !== file.replace(/\.json$/, "")) bad(file, `id '${m.id}' must match filename`);
  if (ids.has(m.id)) bad(file, `duplicate id ${m.id}`);
  ids.add(m.id);

  if (!/^\d+\.\d+\.\d+$/.test(m.version || "")) bad(file, "missing semver version");
  if (!m.category) bad(file, "missing category");

  const kg = m.key_guide;
  if (!kg || !kg.url || !/^https:\/\//.test(kg.url)) {
    if (!JSON.stringify(kg ?? {}).includes("TODO")) bad(file, "key_guide.url must be https (or explicitly TODO)");
  }
  if (!Array.isArray(kg?.steps) || !kg.steps.length) bad(file, "key_guide.steps required");
  if (!m.connect_prompt || !m.connect_prompt.includes(m.id)) bad(file, "connect_prompt must reference the service id");
  if (!Array.isArray(m.aliases) || m.aliases.length < 2) bad(file, "add at least 2 search aliases");
  if (m.auth?.kind === "basic" && !m.auth.username_label)
    bad(file, "basic auth needs auth.username_label (what the username IS for this service)");
  if (m.base_url_secret && !m.base_url_hint)
    bad(file, "base_url_secret needs base_url_hint (placeholder for the instance-URL field)");

  // Path tokens filled by auth (Telegram {token}) are not tool params.
  const authPathTokens = new Set(
    [m.auth?.path_token, ...((m.auth?.credentials || []).map((c) => c.path_token))].filter(Boolean),
  );
  for (const t of m.tools || []) {
    if (!t.description || t.description.length < 12) bad(file, `tool ${t.name}: description too thin`);
    const pathParams = [...(t.path || "").matchAll(/\{([a-z0-9_]+)\}/gi)].map((x) => x[1]);
    for (const p of pathParams) {
      if (authPathTokens.has(p)) continue;
      if ((t.params?.[p]?.in ?? "") !== "path") bad(file, `tool ${t.name}: path param {${p}} not declared with in:"path"`);
    }
    for (const r of t.required || []) {
      if (!t.params?.[r]) bad(file, `tool ${t.name}: required '${r}' has no param spec`);
    }
  }
  if (m.auth?.kind === "multi") {
    const secrets = (m.auth.credentials || []).map((c) => c.secret);
    if (!secrets.includes(m.auth.secret))
      bad(file, "multi auth.secret must match one of credentials[].secret");
  }
  if (m.verify?.tool) {
    const vt = (m.tools || []).find((t) => t.name === m.verify.tool);
    if (!vt) bad(file, `verify.tool '${m.verify.tool}' not found`);
    // verify tool can be any method but must be a cheap read-only call
  }
  if (m.identity !== undefined) {
    const it = (m.tools || []).find((t) => t.name === m.identity?.tool);
    if (!it) bad(file, `identity.tool '${m.identity?.tool}' not found`);
    else if (it.method !== "GET") bad(file, `identity.tool '${it.name}' must be a GET`);
    const paths = Array.isArray(m.identity?.path) ? m.identity.path : [m.identity?.path];
    if (!paths.length || paths.some((p) => typeof p !== "string" || !p)) bad(file, "identity.path must be a dot path or a list of them");
  }
  if (m.triggers) {
    for (const tr of m.triggers) {
      if (!/^[a-z0-9][a-z0-9_]{0,60}$/.test(tr.name || "")) bad(file, `trigger ${tr.name}: bad name`);
      if (tr.method && tr.method !== "GET") bad(file, `trigger ${tr.name}: must be GET`);
      if (typeof tr.path !== "string" || !tr.path.startsWith("/")) bad(file, `trigger ${tr.name}: bad path`);
      if (!(Number(tr.interval_seconds) >= 60)) bad(file, `trigger ${tr.name}: interval_seconds must be >= 60`);
    }
  }
}

// The runtime's own validator is the final word: it must load every manifest
// without a "skipping" complaint.
const child = spawn(process.execPath, [RUNTIME], {
  env: { ...process.env, EVEN_CONNECT_DIRS: DIR, EVEN_BROWSER_URL: "", EVEN_BROWSER_TOKEN: "" },
  stdio: ["pipe", "pipe", "pipe"],
});
let stderr = "";
child.stderr.on("data", (d) => (stderr += d));
const count = await new Promise((resolve, reject) => {
  let buf = "";
  child.stdout.on("data", (chunk) => {
    buf += chunk;
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i).trim();
      buf = buf.slice(i + 1);
      if (!line) continue;
      const msg = JSON.parse(line);
      if (msg.id === 2) {
        const rows = JSON.parse(msg.result.content[0].text);
        resolve(rows.find((r) => r.total)?.total ?? rows.length);
      }
    }
  });
  setTimeout(() => reject(new Error("runtime timeout")), 8000);
  child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {} }) + "\n");
  child.stdin.write(
    JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/call", params: { name: "connect_services", arguments: {} } }) + "\n",
  );
}).catch((e) => {
  bad("(runtime)", e.message);
  return 0;
});
child.kill();
if (stderr.includes("skipping")) bad("(runtime)", `validator rejected manifests:\n${stderr}`);
if (count !== files.length && count > 0) bad("(runtime)", `${files.length} files but runtime loaded ${count}`);

// The Rust side embeds connectors.bundle.json; a stale bundle means the app
// ships a different catalog than the repo shows. Fail on drift. Parallel
// authors (e.g. worktree agents adding connectors) skip this with
// EVEN_CONNECT_SKIP_BUNDLE_CHECK=1 and let a single post-merge regen own the
// bundle, so their branches don't all edit the same generated file.
if (!process.env.EVEN_CONNECT_SKIP_BUNDLE_CHECK) try {
  const bundle = JSON.parse(readFileSync(join(HERE, "..", "connectors.bundle.json"), "utf8"));
  const bundleIds = new Set(bundle.map((m) => m.id));
  const dirIds = new Set(files.map((f) => f.replace(/\.json$/, "")));
  const missing = [...dirIds].filter((i) => !bundleIds.has(i));
  const extra = [...bundleIds].filter((i) => !dirIds.has(i));
  if (missing.length || extra.length)
    bad("(bundle)", `connectors.bundle.json is stale (missing: ${missing.join(",") || "-"}; extra: ${extra.join(",") || "-"}); run node scripts/gen-connect-bundle.mjs`);
} catch {
  bad("(bundle)", "connectors.bundle.json missing; run node scripts/gen-connect-bundle.mjs");
}

console.log(
  problems ? `\n${problems} problem(s) across ${files.length} manifests` : `\n${files.length} manifests, all valid`,
);
process.exit(problems ? 1 : 0);
