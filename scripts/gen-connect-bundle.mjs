#!/usr/bin/env node
// Bundle every connector manifest into even-connect/connectors.bundle.json,
// which src-tauri embeds (include_str) so the installed app ships the full
// builtin catalog without a repo checkout. Rerun after adding connectors;
// the validator fails if the bundle drifts from the connectors dir.
//   node scripts/gen-connect-bundle.mjs

import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const SRC = join(ROOT, "even-connect", "connectors");

const manifests = readdirSync(SRC)
  .filter((n) => n.endsWith(".json"))
  .sort()
  .map((n) => JSON.parse(readFileSync(join(SRC, n), "utf8")));

writeFileSync(
  join(ROOT, "even-connect", "connectors.bundle.json"),
  JSON.stringify(manifests, null, 1) + "\n",
);
console.log(`bundled ${manifests.length} connectors`);
