#!/usr/bin/env node
// Compiler test: OpenAPI fixture -> draft manifest -> loaded by the runtime.
// Proves the generated manifest is structurally valid (the runtime's own
// validator accepts it) and the heuristics behave: deprecated and binary
// endpoints skipped, tag spread, param locations mapped, required tracked.
//
// Run: node even-connect/test/compiler.mjs

import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
let failures = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${ok ? "" : `  ${detail}`}`);
  if (!ok) failures++;
}

const out = execFileSync(process.execPath, [
  join(HERE, "..", "tools", "compile.mjs"),
  join(HERE, "fixtures", "petstore.json"),
  "--id",
  "petstore",
  "--max",
  "10",
]);
const m = JSON.parse(out.toString());

check("id + base_url from spec", m.id === "petstore" && m.base_url === "https://api.petstore.example");
const names = m.tools.map((t) => t.name);
check("keeps real operations", names.includes("list_pets") && names.includes("get_pet") && names.includes("create_pet"), names.join(","));
check("skips deprecated", !names.includes("delete_pet"));
check("skips binary endpoints", !names.includes("upload_order_doc"));
check("tag spread reaches orders", names.includes("list_orders"));

const getPet = m.tools.find((t) => t.name === "get_pet");
check("path param mapped + required", getPet.params.petId?.in === "path" && getPet.required?.includes("petId"));
const listPets = m.tools.find((t) => t.name === "list_pets");
check("query param mapped", listPets.params.limit?.in === "query" && listPets.params.limit.type === "integer");
const createPet = m.tools.find((t) => t.name === "create_pet");
check(
  "body params + required from requestBody",
  createPet.body === "json" && createPet.params.name?.in === "body" && createPet.required?.includes("name"),
);

// The strongest structural check: the runtime itself accepts the draft.
const dir = mkdtempSync(join(tmpdir(), "even-connect-compile-"));
execFileSync(process.execPath, [
  join(HERE, "..", "tools", "compile.mjs"),
  join(HERE, "fixtures", "petstore.json"),
  "--id",
  "petstore",
  "--out",
  join(dir, "petstore.json"),
]);
const child = spawn(process.execPath, [join(HERE, "..", "runtime", "even-connect.mjs")], {
  env: { ...process.env, EVEN_CONNECT_DIRS: dir, EVEN_CONNECT_MODE: "direct", EVEN_BROWSER_URL: "", EVEN_BROWSER_TOKEN: "" },
  stdio: ["pipe", "pipe", "pipe"],
});
let stderr = "";
child.stderr.on("data", (d) => (stderr += d));
const listed = await new Promise((resolve, reject) => {
  let buf = "";
  child.stdout.on("data", (chunk) => {
    buf += chunk;
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i).trim();
      buf = buf.slice(i + 1);
      if (!line) continue;
      const msg = JSON.parse(line);
      if (msg.id === 2) resolve(msg.result.tools.map((t) => t.name));
    }
  });
  setTimeout(() => reject(new Error("timeout")), 5000);
  child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {} }) + "\n");
  child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/list" }) + "\n");
});
child.kill();
rmSync(dir, { recursive: true, force: true });
check("runtime loads the draft without validator complaints", listed.includes("petstore_list_pets") && !stderr.includes("skipping"), stderr);

console.log(failures ? `\n${failures} failure(s)` : "\nall checks passed");
process.exit(failures ? 1 : 0);
