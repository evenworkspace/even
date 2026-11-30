#!/usr/bin/env node
// Package a connector manifest for marketplace publishing: canonicalize the
// JSON (RFC 8785 style: lexicographically sorted keys, no insignificant
// whitespace, UTF-8) and compute the sha256 payload digest that the org
// catalog pins and the signing flow (even_agents canonicalizer parity) sign.
//
// Usage: node even-connect/tools/package.mjs even-connect/connectors/stripe.json
// Output: {id, version, digest, bytes, canonical_path}

import { readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";

export function canonicalize(value) {
  if (value === null || typeof value === "number" || typeof value === "boolean")
    return JSON.stringify(value);
  if (typeof value === "string") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(canonicalize).join(",")}]`;
  if (typeof value === "object") {
    const keys = Object.keys(value).sort();
    return `{${keys.map((k) => `${JSON.stringify(k)}:${canonicalize(value[k])}`).join(",")}}`;
  }
  throw new Error(`cannot canonicalize ${typeof value}`);
}

export function packageManifest(raw) {
  const manifest = JSON.parse(raw);
  if (!manifest.id || !manifest.version) throw new Error("manifest needs id and version");
  const canonical = canonicalize(manifest);
  const digest = createHash("sha256").update(canonical, "utf8").digest("hex");
  return { manifest, canonical, digest };
}

// CLI entry (import-safe: tests import the functions above without running it).
if (process.argv[1] && import.meta.url.endsWith(process.argv[1].split("/").pop())) {
  const file = process.argv[2];
  if (!file) {
    console.error("usage: package.mjs <connector.json> [--write-canonical]");
    process.exit(2);
  }
  const { manifest, canonical, digest } = packageManifest(readFileSync(file, "utf8"));
  const out = {
    id: manifest.id,
    version: manifest.version,
    digest: `sha256:${digest}`,
    bytes: Buffer.byteLength(canonical, "utf8"),
  };
  if (process.argv.includes("--write-canonical")) {
    const p = file.replace(/\.json$/, ".canonical.json");
    writeFileSync(p, canonical);
    out.canonical_path = p;
  }
  console.log(JSON.stringify(out, null, 2));
}
