#!/usr/bin/env node
// Import connectors from the APIs.guru OpenAPI directory: every service whose
// published spec declares an HTTPS server and an auth scheme Even Connect can
// hold (API key in a header or query, bearer token, or HTTP basic), and that
// Even does not already have. Tools are picked by compile.mjs from the spec
// itself; auth, docs, category and search aliases come from the spec and the
// directory, never guessed. Services that declare no auth, or only OAuth, are
// skipped: a connector for them would be a guess.
//
// Usage:
//   node even-connect/tools/import-apisguru.mjs <specs-dir> <survey.json> <list.json> [--max-tools 12] [--dry]
// <specs-dir> holds one OpenAPI 3 JSON per provider (Swagger 2 converted),
// <survey.json> the per-provider survey, <list.json> the APIs.guru list.

import { readFileSync, writeFileSync, existsSync, readdirSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const CONNECTORS = join(HERE, "..", "connectors");
const [specsDir, surveyPath, listPath] = process.argv.slice(2);
const maxTools = Number(process.argv[process.argv.indexOf("--max-tools") + 1] || 12) || 12;
const dry = process.argv.includes("--dry");
if (!specsDir || !surveyPath || !listPath) {
  console.error("usage: import-apisguru.mjs <specs-dir> <survey.json> <list.json> [--max-tools N] [--dry]");
  process.exit(2);
}

const survey = JSON.parse(readFileSync(surveyPath, "utf8"));
const list = JSON.parse(readFileSync(listPath, "utf8"));
const existing = new Set(readdirSync(CONNECTORS).filter((f) => f.endsWith(".json")).map((f) => f.slice(0, -5)));
const existingDomains = new Set(
  [...existing].map((id) => JSON.parse(readFileSync(join(CONNECTORS, `${id}.json`), "utf8")).domain).filter(Boolean),
);

const plain = (s) =>
  String(s || "")
    .replace(/<[^>]+>/g, " ")
    .replace(/[`*_#>\[\]]/g, "")
    .replace(/\(https?:[^)]*\)/g, "")
    .replace(/[—–]/g, ", ")
    .replace(/\s+/g, " ")
    .trim();
const firstSentence = (s) => {
  const t = plain(s);
  const m = t.match(/^(.{20,220}?[.!?])(\s|$)/);
  return (m ? m[1] : t.slice(0, 200)).trim();
};

function slugFor(prov) {
  const host = prov.replace(/^(api|www|developer|developers)\./, "");
  const labels = host.split(".");
  let id = labels[0].toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
  if (!/^[a-z]/.test(id)) id = `x${id}`;
  if (existing.has(id) && labels.length > 2) id = `${id}-${labels[1]}`;
  return id;
}

function cleanName(title, prov) {
  let n = plain(title)
    .replace(/\b(REST|HTTP|Public|Open)?\s*API(s)?\b.*$/i, "")
    .replace(/\s+v?\d+(\.\d+)*$/i, "")
    .replace(/[-:,|]+$/, "")
    .trim();
  if (n.length < 2 || n.length > 40) n = prov.replace(/^(api|www)\./, "").split(".")[0];
  return n.charAt(0).toUpperCase() + n.slice(1);
}

/** The first auth scheme Even can hold, as a manifest auth block. */
function authFor(spec, secret) {
  const schemes = spec.components?.securitySchemes || {};
  const order = ["apiKey-header", "http-bearer", "apiKey-query", "http-basic"];
  const tagged = Object.values(schemes).map((s) => ({
    s,
    kind: s.type === "http" ? `http-${String(s.scheme || "").toLowerCase()}` : s.type === "apiKey" ? `apiKey-${s.in}` : s.type,
  }));
  for (const want of order) {
    const hit = tagged.find((t) => t.kind === want);
    if (!hit) continue;
    const s = hit.s;
    if (want === "apiKey-header") {
      if (/^authorization$/i.test(s.name)) return { kind: "api_key", secret, in: "header", header: "Authorization", format: "Bearer {secret}" };
      return { kind: "api_key", secret, in: "header", header: s.name, format: "{secret}" };
    }
    if (want === "http-bearer") return { kind: "api_key", secret, in: "header", header: "Authorization", format: "Bearer {secret}" };
    if (want === "apiKey-query") return { kind: "api_key", secret, in: "query", query: s.name, format: "{secret}" };
    if (want === "http-basic") return { kind: "basic", secret, username_label: "Username", key_label: "Password or API token" };
  }
  return null;
}

let made = 0;
const skipped = [];
for (const row of survey) {
  if (!row.https || row.ops < 2) continue;
  const prov = row.prov;
  const domain = prov.replace(/^(api|www)\./, "");
  if (existingDomains.has(domain) || existingDomains.has(prov)) continue;
  const specFile = join(specsDir, `${prov}.json`);
  if (!existsSync(specFile)) continue;
  const spec = JSON.parse(readFileSync(specFile, "utf8"));
  const id = slugFor(prov);
  if (existing.has(id)) {
    skipped.push(`${prov}: id ${id} taken`);
    continue;
  }
  const secret = `${id.toUpperCase().replace(/[^A-Z0-9]+/g, "_")}_API_KEY`.replace(/^([0-9])/, "X$1");
  const auth = authFor(spec, secret);
  if (!auth) continue;

  const name = cleanName(row.title || spec.info?.title, prov);
  const res = spawnSync(
    process.execPath,
    [join(HERE, "compile.mjs"), specFile, "--id", id, "--name", name, "--base-url", row.https, "--secret", secret, "--max", String(maxTools)],
    { encoding: "utf8" },
  );
  if (res.status !== 0) {
    skipped.push(`${prov}: compile failed ${res.stderr.trim().split("\n").pop()}`);
    continue;
  }
  const m = JSON.parse(res.stdout);
  if (!m.tools?.length || m.tools.length < 2) {
    skipped.push(`${prov}: fewer than 2 usable tools`);
    continue;
  }

  const entry = list[row.key]?.versions?.[list[row.key]?.preferred] || {};
  const info = entry.info || spec.info || {};
  const cats = info["x-apisguru-categories"] || [];
  const docs =
    [spec.externalDocs?.url, info["x-origin"]?.[0]?.url?.replace(/\/[^/]*\.(json|ya?ml)$/i, ""), info.contact?.url, `https://${domain}`].find(
      (u) => typeof u === "string" && /^https:\/\//.test(u) && !/\.(json|ya?ml)(\?|$)/i.test(u),
    ) || `https://${domain}`;
  const words = name.toLowerCase().split(/[^a-z0-9]+/).filter((w) => w.length > 2);
  const aliases = [...new Set([...cats.map((c) => c.replace(/_/g, " ")), ...words, domain.split(".")[0]])].slice(0, 6);
  if (aliases.length < 2) aliases.push("api");
  const keyWord = auth.kind === "basic" ? "username and password (or API token)" : "API key";

  // A tool whose URL needs a value the spec never declares cannot be called.
  const callable = m.tools.filter((t) =>
    [...t.path.matchAll(/\{([^}]+)\}/g)].every(([, p]) => t.params?.[p]?.in === "path"),
  );
  const tools = callable.map((t) => ({
    ...t,
    // A one-word spec summary ("Query") is not enough for an agent to pick
    // the right call: say what it hits too.
    description: (() => {
      const d = plain(t.description);
      return d.length >= 24 ? d : `${d || "Call"} (${t.method} ${t.path})`;
    })(),
    params: Object.fromEntries(
      Object.entries(t.params || {}).map(([k, p]) => [k, { ...p, ...(p.description ? { description: plain(p.description) } : {}) }]),
    ),
  }));
  if (tools.length < 2) {
    skipped.push(`${prov}: fewer than 2 callable tools`);
    continue;
  }
  const verify = tools.find((t) => t.method === "GET" && !(t.required || []).length && !/\{/.test(t.path));

  const manifest = {
    id,
    name,
    version: "0.1.0",
    category: (cats[0] || "developer_tools").replace(/_/g, "-"),
    base_url: row.https.replace(/\/$/, ""),
    docs,
    use_case: firstSentence(info.description) || `Work with ${name} through its API.`,
    domain,
    aliases,
    key_guide: {
      url: docs,
      steps: [
        `Sign in to ${name} and open the developer or API settings.`,
        `Create an ${keyWord} for Even.`,
        "Copy it and paste it into Even when asked.",
      ],
      key_hint: "",
    },
    ...(verify ? { verify: { tool: verify.name } } : {}),
    connect_prompt: `Connect ${name} to Even: call connect_begin("${id}") on the even-connect MCP and walk me through it.`,
    auth,
    tools,
  };
  const text = JSON.stringify(manifest, null, 2).replace(/[—–]/g, ", ") + "\n";
  if (!dry) writeFileSync(join(CONNECTORS, `${id}.json`), text);
  existing.add(id);
  existingDomains.add(domain);
  made++;
}
console.log(`${dry ? "would write" : "wrote"} ${made} connectors`);
if (skipped.length) console.log(`skipped ${skipped.length}:\n  ${skipped.slice(0, 30).join("\n  ")}`);
