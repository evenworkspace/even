#!/usr/bin/env node
// Bundle + validate the first-party role packs (packs/<id>/pack.json) into
// packs/packs.bundle.json, which src-tauri embeds (include_str) so the installed
// app ships every pack fully offline. Skill files referenced by each pack are
// inlined as { name, content }. Validation fails the build if a pack is
// malformed or references a connector / stack template / skill that does not
// exist, mirroring the fail-closed spirit of even_agents/manifest.rs.
//   node scripts/gen-packs-bundle.mjs

import { readdirSync, readFileSync, writeFileSync, existsSync, statSync } from "node:fs";
import { join, dirname, basename } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const PACKS = join(ROOT, "packs");

const SLUG = /^[a-z0-9][a-z0-9-]{0,63}$/;
const errors = [];
const fail = (pack, msg) => errors.push(`${pack}: ${msg}`);

// Referenced-id universes: the connect catalog and the built-in docker templates.
const connectorIds = new Set(
  readdirSync(join(ROOT, "even-connect", "connectors"))
    .filter((n) => n.endsWith(".json"))
    .map((n) => n.replace(/\.json$/, ""))
);
const templateIds = new Set(
  JSON.parse(readFileSync(join(ROOT, "src-tauri", "src", "integrations", "templates.json"), "utf8")).map(
    (t) => t.id
  )
);

const dirs = readdirSync(PACKS).filter((n) => {
  const p = join(PACKS, n);
  return statSync(p).isDirectory() && existsSync(join(p, "pack.json"));
});

const packs = [];
for (const dir of dirs.sort()) {
  const path = join(PACKS, dir, "pack.json");
  let p;
  try {
    p = JSON.parse(readFileSync(path, "utf8"));
  } catch (e) {
    fail(dir, `pack.json does not parse: ${e.message}`);
    continue;
  }

  if (p.id !== dir) fail(dir, `id "${p.id}" must match its directory name`);
  if (!SLUG.test(p.id ?? "")) fail(dir, `id must be a slug ([a-z0-9-])`);
  for (const field of ["name", "tagline", "description", "icon", "version", "agent_briefing"]) {
    if (typeof p[field] !== "string" || !p[field].trim()) fail(dir, `missing or empty "${field}"`);
  }
  for (const field of ["skills", "connectors", "stack_templates", "suggested_agents"]) {
    if (!Array.isArray(p[field])) fail(dir, `"${field}" must be an array`);
  }
  // House rule: no em-dashes anywhere in pack copy.
  if (/—/.test(JSON.stringify(p))) fail(dir, "copy contains an em-dash");

  for (const c of p.connectors ?? []) {
    if (!connectorIds.has(c)) fail(dir, `unknown connector id "${c}"`);
  }
  for (const t of p.stack_templates ?? []) {
    if (!templateIds.has(t)) fail(dir, `unknown stack template id "${t}"`);
  }

  // Inline each referenced skill dir (must contain a SKILL.md) as { name, content }.
  const skills = [];
  for (const rel of p.skills ?? []) {
    const skillDir = join(PACKS, dir, rel);
    const doc = join(skillDir, "SKILL.md");
    if (!skillDir.startsWith(join(PACKS, dir))) {
      fail(dir, `skill path "${rel}" escapes the pack directory`);
      continue;
    }
    if (!existsSync(doc)) {
      fail(dir, `skill "${rel}" has no SKILL.md`);
      continue;
    }
    const name = basename(rel);
    if (!/^[a-zA-Z0-9][a-zA-Z0-9_-]*$/.test(name)) {
      fail(dir, `skill name "${name}" is not a valid skill slug`);
      continue;
    }
    skills.push({ name, content: readFileSync(doc, "utf8") });
  }

  packs.push({ ...p, skills });
}

const ids = packs.map((p) => p.id);
for (const id of ids) {
  if (ids.filter((x) => x === id).length > 1) fail(id, "duplicate pack id");
}
// The final bundle (inlined skill content included) must hold the rule too.
if (/—/.test(JSON.stringify(packs))) fail("bundle", "bundled content contains an em-dash");

if (errors.length) {
  console.error("pack validation failed:");
  for (const e of errors) console.error(`  - ${e}`);
  process.exit(1);
}

writeFileSync(join(PACKS, "packs.bundle.json"), JSON.stringify(packs, null, 1) + "\n");
console.log(
  `bundled ${packs.length} packs: ${packs
    .map((p) => `${p.id} (${p.skills.length} skills, ${p.connectors.length} connectors, ${p.stack_templates.length} stacks)`)
    .join(", ")}`
);
