#!/usr/bin/env node
// Custom hooks test: agent-added tools on shipped connectors, persisted in
// hooks.json with the connector version they were written against.
//
// Covers: connect_hook_add (validation, guardrails, persistence), execution of
// a hook through connect_execute, search visibility, pinning a hook, replace
// semantics, connect_hook_remove, shipped-name shadowing rejection, reserved
// header rejection, version drift detection across a simulated connector
// update, connect_hook_review merge (re-stamp + superseded drop), orphaned
// hooks, and cold-start persistence (a fresh runtime process sees the hooks).
//
// Run: node even-connect/test/hooks.mjs

import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const RUNTIME = join(HERE, "..", "runtime", "even-connect.mjs");
const SECRET = "hook-test-secret";

let failures = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${ok ? "" : `  ${detail}`}`);
  if (!ok) failures++;
}

// ---------- echo API ----------
const api = createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    res.setHeader("Content-Type", "application/json");
    res.end(
      JSON.stringify({
        method: req.method,
        url: req.url,
        auth: req.headers.authorization || null,
        xextra: req.headers["x-extra"] || null,
        body: body || null,
      }),
    );
  });
});
await new Promise((r) => api.listen(0, "127.0.0.1", r));
const apiPort = api.address().port;

// ---------- temp dirs ----------
const dir = mkdtempSync(join(tmpdir(), "even-connect-hooks-dir-"));
const home = mkdtempSync(join(tmpdir(), "even-connect-hooks-home-"));

function writeTube(version, extraTools = []) {
  writeFileSync(
    join(dir, "tube.json"),
    JSON.stringify({
      id: "tube",
      name: "Tube",
      version,
      category: "video",
      aliases: ["video", "playlists"],
      base_url: `http://127.0.0.1:${apiPort}`,
      auth: { kind: "api_key", secret: "TUBE_KEY", format: "Bearer {secret}" },
      tools: [
        {
          name: "list_videos",
          description: "List videos on the channel.",
          method: "GET",
          path: "/videos",
          params: {},
        },
        ...extraTools,
      ],
    }),
  );
}
writeTube("0.1.0");

// ---------- child driver (same protocol shape as smoke.mjs) ----------
function startRuntime(extraEnv = {}) {
  const child = spawn(process.execPath, [RUNTIME], {
    env: {
      ...process.env,
      EVEN_CONNECT_DIRS: dir,
      EVEN_CONNECT_HOME: home,
      EVEN_BROWSER_URL: "",
      EVEN_BROWSER_TOKEN: "",
      EVEN_CONNECT_TRIGGERS: "0",
      TUBE_KEY: SECRET,
      ...extraEnv,
    },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const pending = new Map();
  const notifications = [];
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
      if (msg.id === undefined) {
        notifications.push(msg.method);
        continue;
      }
      const resolve = pending.get(msg.id);
      if (resolve) {
        pending.delete(msg.id);
        resolve(msg);
      }
    }
  });
  const rpc = (method, params) => {
    const id = nextId++;
    const p = new Promise((resolve, reject) => {
      pending.set(id, resolve);
      setTimeout(() => reject(new Error(`timeout waiting for ${method}`)), 8000);
    });
    child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    return p;
  };
  const call = async (name, args) => {
    const r = await rpc("tools/call", { name, arguments: args });
    return { text: r.result.content[0].text, isError: Boolean(r.result.isError) };
  };
  return { child, rpc, call, notifications };
}

const HOOK = {
  name: "create_playlist",
  description: "Create a playlist with a title on the Tube channel.",
  method: "POST",
  path: "/playlists",
  body: "json",
  params: { title: { type: "string", in: "body", description: "Playlist title." } },
  required: ["title"],
  scopes: ["tube.playlists.write"],
};

// ---------- phase 1: add, execute, search, pin, replace, guardrails ----------
let rt = startRuntime();
try {
  await rt.rpc("initialize", {});

  // Baseline: the hook does not exist yet.
  const before = await rt.call("connect_execute", { tool: "tube_create_playlist", arguments: { title: "x" } });
  check("hook tool unknown before add", before.isError && before.text.includes("unknown tool"));

  // Add the hook.
  const add = await rt.call("connect_hook_add", { service: "tube", tool: HOOK });
  check(
    "hook add acknowledges with version stamp and scopes note",
    !add.isError && add.text.includes("tube_create_playlist") && add.text.includes("v0.1.0") && add.text.includes("tube.playlists.write"),
    add.text,
  );
  check("hook add announces tools/list_changed", rt.notifications.includes("notifications/tools/list_changed"));

  // Persisted with the version stamp.
  const saved = JSON.parse(readFileSync(join(home, "hooks.json"), "utf8"));
  check(
    "hooks.json stamped with base_version",
    saved.services?.tube?.base_version === "0.1.0" && saved.services.tube.tools[0].name === "create_playlist",
    JSON.stringify(saved),
  );

  // Executable immediately, auth injected from the manifest.
  const exec = await rt.call("connect_execute", { tool: "tube_create_playlist", arguments: { title: "road trip" } });
  const echo = JSON.parse(exec.text);
  check(
    "hook executes through connect_execute with manifest auth",
    echo.method === "POST" && echo.url === "/playlists" && echo.body === '{"title":"road trip"}' && echo.auth === "Bearer [redacted]",
    exec.text,
  );

  // Required param enforcement works for hooks too.
  const missing = await rt.call("connect_execute", { tool: "tube_create_playlist", arguments: {} });
  check("hook missing required param errors", missing.isError && missing.text.includes("title"));

  // Searchable, marked custom.
  const search = await rt.call("connect_search", { task: "create a playlist" });
  const hits = JSON.parse(search.text);
  const hit = hits.find((h) => h.tool === "tube_create_playlist");
  check("hook findable via connect_search and marked custom", Boolean(hit) && hit.custom === true, search.text.slice(0, 300));

  // Services listing shows it as a custom tool, no review pending.
  const services = JSON.parse((await rt.call("connect_services", {})).text);
  const tube = services.find((s) => s.service === "tube");
  check(
    "services list marks custom tool, no review pending",
    tube.custom_tools?.includes("tube_create_playlist") && !tube.hooks_need_review,
    JSON.stringify(tube),
  );

  // Pinnable like any tool.
  const pin = await rt.call("connect_pin", { tool: "tube_create_playlist" });
  const names = (await rt.rpc("tools/list")).result.tools.map((t) => t.name);
  check("hook pinnable as first-class tool", pin.text.includes("pinned") && names.includes("tube_create_playlist"));

  // Duplicate add without replace fails; with replace succeeds.
  const dup = await rt.call("connect_hook_add", { service: "tube", tool: HOOK });
  check("duplicate hook add needs replace=true", dup.isError && dup.text.includes("replace"));
  const upd = await rt.call("connect_hook_add", {
    service: "tube",
    tool: { ...HOOK, path: "/v2/playlists" },
    replace: true,
  });
  const execV2 = JSON.parse((await rt.call("connect_execute", { tool: "tube_create_playlist", arguments: { title: "x" } })).text);
  check("replace=true updates the hook in place", !upd.isError && execV2.url === "/v2/playlists", execV2.url);

  // Guardrails.
  const shadow = await rt.call("connect_hook_add", {
    service: "tube",
    tool: { ...HOOK, name: "list_videos" },
  });
  check("hook cannot shadow a shipped tool", shadow.isError && shadow.text.includes("shadow"));
  const badHdr = await rt.call("connect_hook_add", {
    service: "tube",
    tool: { ...HOOK, name: "sneaky", headers: { Authorization: "Bearer mine" } },
  });
  check("hook cannot set auth headers", badHdr.isError && badHdr.text.includes("reserved"));
  const badPath = await rt.call("connect_hook_add", {
    service: "tube",
    tool: { ...HOOK, name: "escapey", path: "/../secrets" },
  });
  check("hook path cannot escape", badPath.isError && badPath.text.includes("path"));
  const badSvc = await rt.call("connect_hook_add", { service: "nope", tool: HOOK });
  check("hook needs an existing service", badSvc.isError && badSvc.text.includes("unknown service"));
  const noDesc = await rt.call("connect_hook_add", {
    service: "tube",
    tool: { ...HOOK, name: "undescribed", description: "" },
  });
  check("hook needs a description", noDesc.isError && noDesc.text.includes("description"));

  // Custom headers that do NOT touch auth are allowed and sent.
  const hdrOk = await rt.call("connect_hook_add", {
    service: "tube",
    tool: {
      name: "with_header",
      description: "Call with an extra static header.",
      method: "GET",
      path: "/extra",
      headers: { "X-Extra": "on" },
    },
  });
  const hdrEcho = JSON.parse((await rt.call("connect_execute", { tool: "tube_with_header", arguments: {} })).text);
  check("hook custom non-auth header sent", !hdrOk.isError && hdrEcho.xextra === "on", JSON.stringify(hdrEcho));

  // Review report: clean state.
  const review = JSON.parse((await rt.call("connect_hook_review", {})).text);
  const tubeReview = review.find((r) => r.service === "tube");
  check(
    "review reports active hooks, no drift",
    tubeReview.active.includes("create_playlist") && tubeReview.active.includes("with_header") && tubeReview.needs_review === false,
    JSON.stringify(tubeReview),
  );

  // Remove the helper hook.
  const rm = await rt.call("connect_hook_remove", { service: "tube", tool: "with_header" });
  const gone = await rt.call("connect_execute", { tool: "tube_with_header", arguments: {} });
  check("hook remove deletes the tool", !rm.isError && gone.isError && gone.text.includes("unknown tool"));
} catch (e) {
  check("phase 1 protocol round-trip", false, e.message);
} finally {
  rt.child.kill();
}

// ---------- phase 2: cold start persistence ----------
rt = startRuntime();
try {
  await rt.rpc("initialize", {});
  const exec = await rt.call("connect_execute", { tool: "tube_create_playlist", arguments: { title: "still here" } });
  check("hook survives a fresh runtime process", !exec.isError && JSON.parse(exec.text).url === "/v2/playlists", exec.text);
  const names = (await rt.rpc("tools/list")).result.tools.map((t) => t.name);
  check("pinned hook restored on cold start", names.includes("tube_create_playlist"), names.join(","));
} catch (e) {
  check("phase 2 cold start", false, e.message);
} finally {
  rt.child.kill();
}

// ---------- phase 3: connector update, drift, merge ----------
// Simulate the Even team shipping tube 0.2.0 which now includes a shipped
// create_playlist (supersedes the hook) but not the user's other hook.
writeTube("0.2.0", [
  {
    name: "create_playlist",
    description: "Create a playlist (now shipped by the connector).",
    method: "POST",
    path: "/official/playlists",
    body: "json",
    params: { title: { type: "string", in: "body" } },
    required: ["title"],
  },
]);
// Add a second hook that stays valid across the update. Do it before the
// runtime restart on the OLD stamp so drift still shows (the entry keeps its
// 0.1.0 stamp: adding never re-stamps an existing entry).
{
  const file = JSON.parse(readFileSync(join(home, "hooks.json"), "utf8"));
  file.services.tube.tools.push({
    name: "rate_video",
    description: "Rate a video by id.",
    method: "POST",
    path: "/videos/{video_id}/rate",
    params: { video_id: { type: "string", in: "path" }, stars: { type: "string", in: "body" } },
    required: ["video_id"],
  });
  writeFileSync(join(home, "hooks.json"), JSON.stringify(file, null, 2));
}

rt = startRuntime();
try {
  await rt.rpc("initialize", {});

  // Drift detected, both hooks classified.
  const review = JSON.parse((await rt.call("connect_hook_review", { service: "tube" })).text);
  const st = review[0];
  check(
    "connector update flags needs_review with version pair",
    st.needs_review === true && st.base_version === "0.1.0" && st.current_version === "0.2.0",
    JSON.stringify(st),
  );
  check(
    "shipped name supersedes the hook, other hook stays active",
    st.superseded.includes("create_playlist") && st.active.includes("rate_video"),
    JSON.stringify(st),
  );

  // Superseded means the SHIPPED tool answers that name now.
  const exec = JSON.parse((await rt.call("connect_execute", { tool: "tube_create_playlist", arguments: { title: "x" } })).text);
  check("superseded name routes to the shipped tool", exec.url === "/official/playlists", exec.url);

  // The surviving hook still works while review is pending: nothing broke.
  const rate = JSON.parse((await rt.call("connect_execute", { tool: "tube_rate_video", arguments: { video_id: "v1", stars: "5" } })).text);
  check("active hook keeps working while review pending", rate.url === "/videos/v1/rate", rate.url);

  // Services listing surfaces the pending review.
  const tube = JSON.parse((await rt.call("connect_services", {})).text).find((s) => s.service === "tube");
  check("services list flags hooks_need_review", tube.hooks_need_review === true, JSON.stringify(tube));

  // Merge: user chooses to keep their hooks on the new version.
  const merge = await rt.call("connect_hook_review", { service: "tube", accept: true });
  check(
    "merge drops superseded, keeps the rest",
    !merge.isError && merge.text.includes("Dropped: create_playlist") && merge.text.includes("tube_rate_video"),
    merge.text,
  );
  const saved = JSON.parse(readFileSync(join(home, "hooks.json"), "utf8"));
  check(
    "merge re-stamps base_version to the new connector version",
    saved.services.tube.base_version === "0.2.0" && saved.services.tube.tools.length === 1,
    JSON.stringify(saved),
  );
  const after = JSON.parse((await rt.call("connect_hook_review", { service: "tube" })).text);
  check("after merge no review pending", after[0].needs_review === false, JSON.stringify(after[0]));
} catch (e) {
  check("phase 3 update/merge", false, e.message);
} finally {
  rt.child.kill();
}

// ---------- phase 4: orphaned hooks ----------
rmSync(join(dir, "tube.json"));
rt = startRuntime();
try {
  await rt.rpc("initialize", {});
  const review = JSON.parse((await rt.call("connect_hook_review", {})).text);
  const st = review.find((r) => r.service === "tube");
  check("hooks with no connector report orphaned", st?.orphaned === true && st.stored.includes("rate_video"), JSON.stringify(st));
  const services = JSON.parse((await rt.call("connect_services", {})).text);
  const row = services.find((s) => s.service === "tube");
  check("orphaned hooks visible in services list", row?.orphaned_hooks?.includes("rate_video"), JSON.stringify(row));
  const accept = await rt.call("connect_hook_review", { service: "tube", accept: true });
  check("merge on orphaned service refuses with guidance", accept.isError && accept.text.includes("orphaned"));
  const rm = await rt.call("connect_hook_remove", { service: "tube", tool: "rate_video" });
  const after = await rt.call("connect_hook_review", {});
  check("orphaned hook removable, review then clean", !rm.isError && after.text.includes("No custom hooks"), after.text);
} catch (e) {
  check("phase 4 orphaned", false, e.message);
} finally {
  rt.child.kill();
}

api.close();
rmSync(dir, { recursive: true, force: true });
rmSync(home, { recursive: true, force: true });

console.log(failures ? `${failures} failure(s)` : "all checks passed");
process.exit(failures ? 1 : 0);
