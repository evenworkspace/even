#!/usr/bin/env node
// P4 test: triggers poller + packaging.
//
// Triggers: a mock API whose cursor value changes on command; the runtime
// polls (test-shortened interval), sets a baseline WITHOUT an event, emits an
// event on change, persists cursor state across a restart (no duplicate
// events), and serves everything through connect_events.
//
// Packaging: canonicalization is key-order independent and digest-stable;
// any content change moves the digest.
//
// Run: node even-connect/test/p4.mjs

import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const RUNTIME = join(HERE, "..", "runtime", "even-connect.mjs");

let failures = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${ok ? "" : `  ${detail}`}`);
  if (!ok) failures++;
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------- packaging ----------
const { canonicalize, packageManifest } = await import("../tools/package.mjs");
const a = canonicalize({ b: 1, a: [true, null, "x"], c: { z: 2, y: 3 } });
const b = canonicalize({ c: { y: 3, z: 2 }, a: [true, null, "x"], b: 1 });
check("canonicalization is key-order independent", a === b, `${a} vs ${b}`);
const p1 = packageManifest(JSON.stringify({ id: "x", version: "0.1.0", tools: [] }));
const p2 = packageManifest(JSON.stringify({ version: "0.1.0", id: "x", tools: [] }));
const p3 = packageManifest(JSON.stringify({ id: "x", version: "0.1.1", tools: [] }));
check("digest stable under reordering", p1.digest === p2.digest);
check("digest moves on content change", p1.digest !== p3.digest);

// ---------- triggers ----------
let latestId = "run-1";
const api = createServer((req, res) => {
  res.setHeader("Content-Type", "application/json");
  res.end(JSON.stringify([{ id: latestId, status: "success" }]));
});
await new Promise((r) => api.listen(0, "127.0.0.1", r));
const port = api.address().port;

const dir = mkdtempSync(join(tmpdir(), "even-connect-p4-"));
const home = mkdtempSync(join(tmpdir(), "even-connect-p4-home-"));
writeFileSync(
  join(dir, "pollee.json"),
  JSON.stringify({
    id: "pollee",
    name: "Pollee",
    version: "0.1.0",
    base_url: `http://127.0.0.1:${port}`,
    auth: { kind: "api_key", secret: "POLLEE_KEY", format: "Bearer {secret}" },
    triggers: [
      {
        name: "new_run",
        description: "A new run appeared.",
        method: "GET",
        path: "/runs",
        // Shipped manifests must be >= 60s (validator); the runtime floor is
        // EVEN_CONNECT_TRIGGER_MIN, which this test lowers to 1s.
        interval_seconds: 1,
        cursor: { path: "0.id" },
      },
    ],
    tools: [{ name: "noop", description: "List runs from the mock.", method: "GET", path: "/runs", params: {} }],
  }),
);

function startRuntime() {
  const child = spawn(process.execPath, [RUNTIME], {
    env: {
      ...process.env,
      EVEN_CONNECT_DIRS: dir,
      EVEN_CONNECT_HOME: home,
      EVEN_CONNECT_TRIGGER_MIN: "1",
      EVEN_BROWSER_URL: "",
      EVEN_BROWSER_TOKEN: "",
      POLLEE_KEY: "pk",
    },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const pending = new Map();
  let nextId = 1;
  let buf = "";
  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    buf += chunk;
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i).trim();
      buf = buf.slice(i + 1);
      if (!line) continue;
      const msg = JSON.parse(line);
      if (msg.id === undefined) continue;
      pending.get(msg.id)?.(msg);
      pending.delete(msg.id);
    }
  });
  const rpc = (method, params) => {
    const id = nextId++;
    const p = new Promise((resolve, reject) => {
      pending.set(id, resolve);
      setTimeout(() => reject(new Error(`timeout ${method}`)), 8000);
    });
    child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    return p;
  };
  const events = async () => {
    const r = await rpc("tools/call", { name: "connect_events", arguments: {} });
    const text = r.result.content[0].text;
    return text.startsWith("[") ? JSON.parse(text) : [];
  };
  return { child, rpc, events };
}

const rt = startRuntime();
try {
  await rt.rpc("initialize", {});
  await sleep(1500); // first poll: baseline only
  check("baseline poll emits no event", (await rt.events()).length === 0);

  latestId = "run-2";
  await sleep(1500);
  const after = await rt.events();
  check(
    "cursor change emits an event",
    after.length === 1 && after[0].service === "pollee" && after[0].cursor === "run-2",
    JSON.stringify(after),
  );
} catch (e) {
  check("trigger loop", false, e.message);
} finally {
  rt.child.kill();
}

// Restart: persisted cursor means an unchanged value emits nothing new.
const rt2 = startRuntime();
try {
  await rt2.rpc("initialize", {});
  await sleep(1500);
  const events = await rt2.events();
  check("cursor persists across restart (no duplicate)", events.length === 1, JSON.stringify(events));

  latestId = "run-3";
  await sleep(1500);
  const more = await rt2.events();
  check("new change after restart emits", more.length === 2 && more[1].cursor === "run-3", JSON.stringify(more));

  const since = await rt2.rpc("tools/call", {
    name: "connect_events",
    arguments: { since: more[0].at },
  });
  const filtered = JSON.parse(since.result.content[0].text);
  check("since filter works", filtered.length === 1 && filtered[0].cursor === "run-3");
} catch (e) {
  check("trigger restart loop", false, e.message);
} finally {
  rt2.child.kill();
}

api.close();
rmSync(dir, { recursive: true, force: true });
rmSync(home, { recursive: true, force: true });
console.log(failures ? `\n${failures} failure(s)` : "\nall checks passed");
process.exit(failures ? 1 : 0);
