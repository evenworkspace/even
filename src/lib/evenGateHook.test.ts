// @vitest-environment node
// The Claude Code / Grok PreToolUse hook (src-tauri/even-gate.mjs) against a
// fake Even bridge: helper runs are checked with /helper/guard before
// anything else, and its verdict is final.
import { spawn } from "node:child_process";
import { createServer, type Server } from "node:http";
import { resolve } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

const HOOK = resolve(__dirname, "../../src-tauri/even-gate.mjs");

type Reply = Record<string, unknown>;

function fakeBridge(routes: Record<string, Reply>): Promise<{ url: string; calls: string[]; server: Server }> {
  const calls: string[] = [];
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      calls.push(req.url ?? "");
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify(routes[req.url ?? ""] ?? { ok: true }));
    });
  });
  return new Promise((ok) =>
    server.listen(0, "127.0.0.1", () => {
      const a = server.address();
      const port = typeof a === "object" && a ? a.port : 0;
      ok({ url: `http://127.0.0.1:${port}`, calls, server });
    })
  );
}

function runHook(url: string, run: string, input: unknown): Promise<{ code: number; out: string }> {
  return new Promise((ok) => {
    const p = spawn(process.execPath, [HOOK], {
      env: { PATH: process.env.PATH, EVEN_BROWSER_URL: url, EVEN_BROWSER_TOKEN: "t", EVEN_AGENT_RUN: run },
    });
    let out = "";
    p.stdout.on("data", (d) => (out += d));
    p.on("close", (code) => ok({ code: code ?? 0, out }));
    p.stdin.end(JSON.stringify(input));
  });
}

let server: Server | null = null;
afterEach(() => {
  server?.close();
  server = null;
});

describe("even-gate hook: helper permissions", () => {
  it("denies with Even's reason when the guard says no", async () => {
    const b = await fakeBridge({ "/helper/guard": { ok: true, decision: "deny", reason: "Outside its folders." } });
    server = b.server;
    const r = await runHook(b.url, "run-5", { tool_name: "Write", tool_input: { file_path: "/elsewhere/x" } });
    const d = JSON.parse(r.out).hookSpecificOutput;
    expect(d.permissionDecision).toBe("deny");
    expect(d.permissionDecisionReason).toBe("Outside its folders.");
    expect(b.calls[0]).toBe("/helper/guard");
  });

  it("hands in-scope reads back to Claude without recording them", async () => {
    const b = await fakeBridge({ "/helper/guard": { ok: true, decision: "allow" } });
    server = b.server;
    const r = await runHook(b.url, "run-5", { tool_name: "Read", tool_input: { file_path: "/work/a" } });
    expect(r.code).toBe(0);
    expect(r.out).toBe("");
    expect(b.calls).toEqual(["/helper/guard"]);
  });

  it("does not ask twice after a human approved the scope card", async () => {
    const b = await fakeBridge({ "/helper/guard": { ok: true, decision: "allow", asked: true } });
    server = b.server;
    const r = await runHook(b.url, "run-5", { tool_name: "Bash", tool_input: { command: "git push" } });
    expect(JSON.parse(r.out).hookSpecificOutput.permissionDecision).toBe("allow");
    expect(b.calls).not.toContain("/gate");
  });

  it("leaves Even's own MCP tools to the Even servers, and non-helpers alone", async () => {
    const b = await fakeBridge({ "/helper/guard": { ok: true, decision: "deny", reason: "x" } });
    server = b.server;
    const m = await runHook(b.url, "run-5", { tool_name: "mcp__even__browser_click", tool_input: {} });
    expect(JSON.parse(m.out).hookSpecificOutput.permissionDecision).toBe("allow");
    const a = await runHook(b.url, "chat:ea", { tool_name: "Write", tool_input: { file_path: "/x" } });
    expect(JSON.parse(a.out).hookSpecificOutput.permissionDecision).toBe("allow");
    expect(b.calls).not.toContain("/helper/guard");
  });
});
