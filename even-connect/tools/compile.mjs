#!/usr/bin/env node
// OpenAPI -> Even Connect manifest compiler: the mass-production path to the
// first hundreds of connectors (docs/even-connect-design.md §7). It emits a
// DRAFT: tool selection and agent-facing descriptions still get human
// curation before a connector ships, and re-running against an updated spec
// is the API-drift defense.
//
// Usage:
//   node even-connect/tools/compile.mjs <openapi.json[|url]> --id stripe \
//     [--name Stripe] [--base-url https://api.stripe.com] [--secret STRIPE_API_KEY] \
//     [--max 20] [--out even-connect/connectors/stripe.json]
//
// Heuristics: prefer operations with summaries and shallow paths, spread
// picks across tags so one resource does not eat the whole budget, GETs
// before writes, skip deprecated ops and binary endpoints.

import { readFileSync, writeFileSync } from "node:fs";

function arg(name, fallback = null) {
  const i = process.argv.indexOf(`--${name}`);
  return i > -1 ? process.argv[i + 1] : fallback;
}

const src = process.argv[2];
const id = arg("id");
if (!src || !id) {
  console.error("usage: compile.mjs <openapi.json|url> --id <connector-id> [--name --base-url --secret --max --out]");
  process.exit(2);
}

const spec = JSON.parse(
  /^https?:\/\//.test(src) ? await (await fetch(src)).text() : readFileSync(src, "utf8"),
);

const baseUrl = arg("base-url", spec.servers?.[0]?.url || "");
if (!/^https:\/\//.test(baseUrl)) {
  console.error(`base_url must be https (got '${baseUrl}'); pass --base-url`);
  process.exit(2);
}
const name = arg("name", spec.info?.title || id);
const secret = arg("secret", `${id.toUpperCase().replaceAll(/[^A-Z0-9]+/g, "_")}_API_KEY`);
const max = Number(arg("max", 20));

// ---------- collect candidate operations ----------

function resolveRef(node) {
  if (node && typeof node === "object" && node.$ref) {
    const path = node.$ref.replace(/^#\//, "").split("/");
    let cur = spec;
    for (const p of path) cur = cur?.[p];
    return cur ?? {};
  }
  return node;
}

function schemaType(schema) {
  schema = resolveRef(schema) || {};
  const t = schema.type || (schema.properties ? "object" : "string");
  return ["string", "integer", "number", "boolean", "object", "array"].includes(t) ? t : "string";
}

const METHODS = ["get", "post", "put", "patch", "delete"];
const candidates = [];
for (const [path, ops] of Object.entries(spec.paths || {})) {
  for (const method of METHODS) {
    const op = ops?.[method];
    if (!op || op.deprecated) continue;
    const params = {};
    const required = [];
    for (const raw of [...(ops.parameters || []), ...(op.parameters || [])]) {
      const p = resolveRef(raw);
      if (!p?.name || !["query", "path"].includes(p.in)) continue;
      params[p.name] = {
        type: schemaType(p.schema),
        in: p.in,
        ...(p.description ? { description: String(p.description).split("\n")[0].slice(0, 160) } : {}),
      };
      if (p.required || p.in === "path") required.push(p.name);
    }
    let body;
    const content = resolveRef(op.requestBody)?.content;
    if (content) {
      const json = content["application/json"];
      const form = content["application/x-www-form-urlencoded"];
      const media = json || form;
      if (!media) continue; // binary/multipart endpoints are not agent tools
      body = json ? "json" : "form";
      const schema = resolveRef(media.schema) || {};
      const req = new Set(schema.required || []);
      for (const [key, prop] of Object.entries(schema.properties || {}).slice(0, 12)) {
        const ps = resolveRef(prop);
        params[key] = {
          type: schemaType(ps),
          in: "body",
          ...(ps.description ? { description: String(ps.description).split("\n")[0].slice(0, 160) } : {}),
        };
        if (req.has(key)) required.push(key);
      }
    }
    const toolName = (op.operationId || `${method}_${path}`)
      .replaceAll(/[^a-zA-Z0-9]+/g, "_")
      .replace(/^_+|_+$/g, "")
      .replaceAll(/([a-z0-9])([A-Z])/g, "$1_$2")
      .toLowerCase()
      .slice(0, 60);
    const description = (op.summary || op.description || `${method.toUpperCase()} ${path}`)
      .split("\n")[0]
      .slice(0, 200);
    const depth = path.split("/").filter(Boolean).length;
    const score =
      (op.summary ? 3 : 0) +
      (method === "get" ? 2 : 0) +
      Math.max(0, 3 - depth) +
      (op.operationId ? 1 : 0);
    candidates.push({
      tag: op.tags?.[0] || "untagged",
      score,
      tool: {
        name: toolName,
        description,
        method: method.toUpperCase(),
        path,
        ...(body ? { body } : {}),
        params,
        ...(required.length ? { required } : {}),
      },
    });
  }
}

// Spread the budget across tags (round-robin over per-tag score order) so a
// single resource family cannot consume every slot.
const byTag = new Map();
for (const c of candidates) {
  if (!byTag.has(c.tag)) byTag.set(c.tag, []);
  byTag.get(c.tag).push(c);
}
for (const list of byTag.values()) list.sort((a, b) => b.score - a.score);
const picked = [];
const seen = new Set();
outer: while (picked.length < max) {
  let progressed = false;
  for (const list of byTag.values()) {
    const next = list.shift();
    if (!next) continue;
    if (seen.has(next.tool.name)) continue;
    seen.add(next.tool.name);
    picked.push(next.tool);
    progressed = true;
    if (picked.length >= max) break outer;
  }
  if (!progressed) break;
}

const manifest = {
  id,
  name,
  version: "0.1.0",
  category: arg("category", "other"),
  base_url: baseUrl,
  ...(spec.externalDocs?.url ? { docs: spec.externalDocs.url } : {}),
  key_guide: {
    url: "",
    steps: ["DRAFT: fill in where to create the API key and which scopes it needs."],
    key_hint: ""
  },
  connect_prompt: `Connect ${name} to Even: call connect_begin("${id}") on the even-connect MCP and walk me through it.`,
  auth: {
    kind: "api_key",
    secret,
    in: "header",
    header: "Authorization",
    format: "Bearer {secret}"
  },
  tools: picked,
};

const out = arg("out");
const text = JSON.stringify(manifest, null, 2) + "\n";
if (out) {
  writeFileSync(out, text);
  console.error(`wrote ${out}: ${picked.length} tools from ${candidates.length} operations (DRAFT: curate before shipping)`);
} else {
  process.stdout.write(text);
  console.error(`${picked.length} tools from ${candidates.length} operations (DRAFT: curate before shipping)`);
}
