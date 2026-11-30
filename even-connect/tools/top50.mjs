#!/usr/bin/env node
// Pick the 50 connectors the contract suite (even-connect/test/contract.mjs)
// exercises on every CI run: the marquee services users actually reach for,
// intersected with what exists in even-connect/connectors, topped up
// alphabetically to exactly 50.
//
// Signed-auth connectors (auth.kind === "signed") are excluded: their signers
// rewrite hostnames or fetch tokens from the real service (Pusher clusters,
// Pinecone control plane, Tuya token endpoint), so they cannot be pointed at a
// deterministic localhost fixture. Their signers are unit-tested in smoke.mjs.
//
// CLI: node even-connect/tools/top50.mjs   -> prints the resolved list as JSON.
// API: pickTop50() -> { ids, marquee, filled, missing, excludedSigned }

import { readFileSync, readdirSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
export const CONNECTORS_DIR = join(HERE, "..", "connectors");

// Hand-picked marquee services. Entries that do not exist as connectors are
// skipped (recorded in `missing`); prefixes ending in "*" match any id with
// that prefix (aws-*, gcp-*, azure-*). Alternate spellings are listed side by
// side (telegram-bot/telegram, elasticsearch/elastic-cloud) so the list keeps
// working if a connector is ever renamed.
export const MARQUEE = [
  "stripe", "github", "gitlab", "supabase", "cloudflare-workers-ai", "slack",
  "notion", "linear", "vercel", "netlify", "posthog", "sentry", "datadog",
  "pagerduty", "twilio", "sendgrid", "mailchimp", "hubspot", "salesforce",
  "shopify", "square", "paypal", "airtable", "google-sheets",
  "google-contacts", "calendly", "zoom", "discord", "telegram-bot", "telegram",
  "whatsapp-business", "openai", "anthropic", "replicate", "huggingface",
  "pinecone", "cloudinary", "algolia", "elasticsearch", "elastic-cloud",
  "supabase-management", "digitalocean", "aws-*", "gcp-*", "azure-*",
  "mongodb-atlas", "redis", "planetscale", "neon", "turso", "upstash",
];

export const TARGET = 50;

export function pickTop50(dir = CONNECTORS_DIR) {
  const ids = readdirSync(dir)
    .filter((n) => n.endsWith(".json"))
    .map((n) => n.replace(/\.json$/, ""))
    .sort();
  const idSet = new Set(ids);
  const signed = new Set(
    ids.filter((id) => {
      try {
        return JSON.parse(readFileSync(join(dir, `${id}.json`), "utf8")).auth?.kind === "signed";
      } catch {
        return false;
      }
    }),
  );

  const picked = [];
  const missing = [];
  const excludedSigned = [];
  const take = (id) => {
    if (picked.includes(id)) return;
    if (signed.has(id)) { excludedSigned.push(id); return; }
    picked.push(id);
  };
  for (const entry of MARQUEE) {
    if (entry.endsWith("*")) {
      const prefix = entry.slice(0, -1);
      const hits = ids.filter((id) => id.startsWith(prefix));
      if (!hits.length) missing.push(entry);
      hits.forEach(take);
    } else if (idSet.has(entry)) {
      take(entry);
    } else {
      missing.push(entry);
    }
  }

  const marquee = [...picked];
  const filled = [];
  for (const id of ids) {
    if (picked.length >= TARGET) break;
    if (picked.includes(id) || signed.has(id)) continue;
    picked.push(id);
    filled.push(id);
  }
  return { ids: picked.slice(0, TARGET), marquee, filled, missing, excludedSigned: [...excludedSigned] };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const r = pickTop50();
  console.log(JSON.stringify(r, null, 2));
  if (r.ids.length !== TARGET) {
    console.error(`expected ${TARGET} connectors, resolved ${r.ids.length}`);
    process.exit(1);
  }
}
