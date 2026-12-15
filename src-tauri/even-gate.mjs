#!/usr/bin/env node
// Even approval gate — a Claude Code PreToolUse hook.
//
// For agents Even launched (EVEN_AGENT_RUN set), risky Bash commands pause for a
// one-click approve/deny in the Even app (via the localhost bridge). Everything
// else — and every non-Even claude session — passes straight through.
//
//   exit 0          = allow
//   exit 2 + stderr = block (the stderr text is shown to the agent as the reason)
//
// Fail-open if Even is unreachable, so a bridge hiccup never bricks the agent.

import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const RISKY = [
  /\bgit\s+push\b/,
  /\bgit\s+commit\b/,
  /\bgit\s+reset\s+--hard\b/,
  /\brm\s+-[a-z]*[rf]/,
  /\bsudo\b/,
  /\bnpm\s+publish\b/,
  /\b(?:yarn|pnpm)\s+publish\b/,
  /\b(?:deploy|terraform|kubectl|helm)\b/,
  /\bgh\s+(?:pr|release|repo)\b/,
  /--force\b/,
  /\bchmod\s+-R\b/,
  />\s*\/dev\/sd/,
  // Bulk deletes that do not say rm.
  /\bgit\s+clean\b/,
  /\bfind\b[^|;&]*\s-delete\b/,
  /\bfind\b[^|;&]*-exec(?:dir)?\s+rm\b/,
];
// curl with a request body (POST/PUT) gates as possible exfiltration — UNLESS
// every URL in the command is the loopback Even bridge (agent-to-agent
// delegation posts there; the bridge is token-gated and its dangerous routes
// carry their own gates). Any non-local URL keeps the rule.
// Any upload: -d/--data*/--json, -F/--form, -T/--upload-file, or an explicit
// write method. wget's --post-*/--body-*/--method count the same.
const CURL_BODY =
  /\bcurl\b[^|;&]*(?:\s-[A-Za-z]*[dFT]\b|\s--(?:data(?:-[a-z]+)?|json|form(?:-string)?|upload-file)\b|\s(?:-X|--request)\s*['"]?(?:POST|PUT|PATCH|DELETE)\b)/i;
const WGET_BODY = /\bwget\b[^|;&]*\s--(?:post-(?:file|data)|body-(?:file|data)|method)\b/i;
const curlAllLocal = (cmd) => {
  const urls = cmd.match(/(?:https?:\/\/[^\s"']+|\$\{?EVEN_BROWSER_URL\}?[^\s"']*)/g) || [];
  return (
    urls.length > 0 &&
    urls.every(
      (u) =>
        u.startsWith("$EVEN_BROWSER_URL") ||
        u.startsWith("${EVEN_BROWSER_URL}") ||
        /^https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\])(?:[:/]|$)/.test(u)
    )
  );
};
const isRisky = (cmd) =>
  RISKY.some((r) => r.test(cmd)) || ((CURL_BODY.test(cmd) || WGET_BODY.test(cmd)) && !curlAllLocal(cmd));

// MCP tools auto-allow (so the agent stays autonomous), EXCEPT ones whose name
// signals a destructive or outbound action — those pause for the same Even
// approval as risky Bash. Reads/queries/browser/board/even_* stay autonomous.
const RISKY_MCP =
  /(?:^|_)(?:delete|drop|destroy|deploy|reset|truncate|execute_sql|apply_migration|merge_branch|pause|restore|forget|wipe)(?:_|$)/i;

function endpoint() {
  let url = process.env.EVEN_BROWSER_URL;
  let token = process.env.EVEN_BROWSER_TOKEN;
  if (!url || !token) {
    try {
      const bridgeFile = process.env.EVEN_BRIDGE_FILE || join(homedir(), ".even", "bridge.json");
      const j = JSON.parse(readFileSync(bridgeFile, "utf8"));
      url = url || j.url;
      token = token || j.token;
    } catch {
      /* not found */
    }
  }
  return { url, token };
}

async function call(path, body, timeoutMs) {
  const { url, token } = endpoint();
  if (!url || !token) throw new Error("no bridge");
  const res = await fetch(url + path, {
    method: "POST",
    headers: { "X-Even-Token": token, "Content-Type": "application/json" },
    body: JSON.stringify(body),
    // Only the fire-and-forget calls pass a timeout. The gate registration
    // must not, since a human decision is worth waiting for.
    signal: timeoutMs ? AbortSignal.timeout(timeoutMs) : undefined,
  });
  return res.json();
}

// An MCP call's arguments, short. For Even Connect the tool and the account go
// first and the JSON stays whole, so Even can say which account will act.
function mcpDetail(tool, args) {
  if (!tool.startsWith("mcp__even-connect__")) return JSON.stringify(args).slice(0, 600);
  const { tool: called, account, ...rest } = args;
  const head = { ...(called ? { tool: called } : {}), ...(account ? { account } : {}) };
  const whole = JSON.stringify({ ...head, ...rest });
  if (whole.length <= 600) return whole;
  return JSON.stringify({ ...head, more: JSON.stringify(rest).slice(0, 480) });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// PreToolUse decision: "allow" pre-approves (keeps the agent autonomous), "deny"
// blocks with a reason. Exiting with no output defers to Claude's normal flow.
function decide(permission, reason, updatedInput) {
  const out = {
    hookSpecificOutput: {
      hookEventName: "PreToolUse",
      permissionDecision: permission,
      permissionDecisionReason: reason || "",
    },
  };
  // Approve-with-edit: the human rewrote the command on their phone; Claude
  // runs the rewritten input instead of the original.
  if (updatedInput) out.hookSpecificOutput.updatedInput = updatedInput;
  process.stdout.write(JSON.stringify(out));
  process.exit(0);
}

async function main() {
  let raw = "";
  for await (const c of process.stdin) raw += c;
  let input = {};
  try {
    input = JSON.parse(raw);
  } catch {
    /* ignore */
  }

  // Non-Even claude sessions: defer to the normal permission flow (no output).
  if (!process.env.EVEN_AGENT_RUN) process.exit(0);

  const run = process.env.EVEN_AGENT_RUN;
  // Grok (xAI) loads this hook from ~/.claude/settings.json but sends its own
  // names: its shell tool is run_terminal_command and an MCP tool is
  // server__tool. Map them to Claude's so every rule below applies to both.
  const rawTool = input.tool_name || input.toolName || "";
  const tool =
    rawTool === "run_terminal_command"
      ? "Bash"
      : !rawTool.startsWith("mcp__") && /^[A-Za-z0-9_.-]+?__[A-Za-z0-9_.-]+$/.test(rawTool)
        ? `mcp__${rawTool}`
        : rawTool;
  const command = (input.tool_input && input.tool_input.command) || "";
  const isMcp = tool.startsWith("mcp__");
  const risky = tool === "Bash" ? isRisky(command) : isMcp && RISKY_MCP.test(tool);

  // Helper permissions: a helper (pane run "run-N") declared up front which
  // folders, shell, web and Even tools it may use. Even decides the call and,
  // when it is outside that set, asks the human (this call blocks while the
  // card waits). Bypass mode never widens the set: Even answers "deny". Even's
  // own MCP tools are checked by the Even MCP servers themselves (that covers
  // engines with no hook), so they are skipped here to avoid asking twice.
  const READ_TOOLS = new Set(["Read", "Glob", "Grep", "LS", "NotebookRead"]);
  let guard = null;
  if (run.startsWith("run-") && !/^mcp__(?:even|even-memory|even-connect)__/.test(tool)) {
    try {
      guard = await call("/helper/guard", {
        runId: run,
        identity: process.env.EVEN_AGENT_IDENTITY || "",
        tool,
        input: input.tool_input || {},
        cwd: input.cwd || "",
      });
    } catch {
      guard = null; // bridge down: the posture below still applies
    }
  }

  // Flight recorder: log NATIVE tool calls (Bash, Write, ...) before any
  // decision path, since decide() exits the process immediately and pending I/O
  // would be lost. MCP calls are deliberately skipped: Even's own MCP servers
  // record those at the boundary, which covers every provider including ones
  // with no hook, so recording them here too would double every entry. Reads
  // (which only reach this hook for scoped helpers) are not recorded either.
  // Awaited but bounded: to a live bridge it is a ~1ms localhost POST, and with
  // no bridge the connection is refused instantly. Never fatal.
  if (!isMcp && !READ_TOOLS.has(tool)) try {
    await call("/recording/tool", {
      runId: run,
      name: tool,
      summary: (command || (isMcp ? JSON.stringify(input.tool_input || {}) : "")).slice(0, 600),
      risky,
    }, 1500);
  } catch {
    // recording is best-effort; a tool call must never fail because of it
  }

  if (guard && guard.decision === "deny") {
    decide("deny", guard.reason || "Outside this helper's permissions.");
  }
  // The human already approved this exact call on a scope card: don't ask again.
  if (guard && guard.decision === "allow" && guard.asked) decide("allow");
  // Reads never prompt in Claude Code; once in scope, hand back to it.
  if (READ_TOOLS.has(tool)) process.exit(0);

  // Packaged-agent chats (run id "chat:<install_id>") are governed by the
  // install's capability grants. Ask Even for them; on any failure fall back to
  // the legacy posture below so a bridge hiccup never bricks the agent.
  //   auto mode          -> allow everything (the user opted out of prompts)
  //   granted MCP tool   -> allow (unless risky-by-name, which still gates)
  //   un-granted MCP     -> ESCALATE: gate card with Allow once / Always / Deny
  //   non-MCP w/ grants  -> defer to the CLI allowlist compiled from the manifest
  let gateKind = "risky";
  let grants = null;
  const installId = run.startsWith("chat:") ? run.slice(5) : null;
  if (installId) {
    try {
      grants = await call("/agent-grants", { install: installId });
    } catch {
      grants = null;
    }
  }
  if (grants && grants.found) {
    if (grants.autoMode) decide("allow");
    if (isMcp) {
      const granted =
        grants.hasGrants &&
        (grants.mcpTools || []).some(
          (g) =>
            g.server &&
            (tool === `mcp__${g.server}__${g.method}` ||
              ((g.method === "*" || !g.method) && tool.startsWith(`mcp__${g.server}__`)))
        );
      // Risky-by-name always takes the classic one-time gate, granted or not.
      // Granted + safe runs. Un-granted + safe escalates: the card offers
      // Allow once / Always allow / Deny instead of silently failing. (A legacy
      // record with no grant snapshot escalates everything, and each "Always
      // allow" starts building it a real grant set.)
      if (!risky) {
        if (granted) decide("allow");
        gateKind = "ungranted";
      }
    } else if (!risky) {
      // Bash/Write/Edit/WebFetch under a grant snapshot: the CLI allowlist
      // compiled from the manifest is the authority — a blanket hook allow here
      // would override the sensitive-path denies. Legacy records have no
      // allowlist, so they keep the pager posture.
      if (grants.hasGrants) process.exit(0);
      decide("allow");
    }
  } else if (!risky) {
    // Ad-hoc runs (pager/terminal) and bridge-down fallback: allow everything
    // non-risky so the agent stays autonomous WITHOUT
    // --dangerously-skip-permissions (which would bypass this hook entirely).
    decide("allow");
  }

  // What the human sees in the Even approval card: the Bash command, or for an
  // MCP tool a short rendering of its arguments. Claude Code's Bash input also
  // carries `description` — the agent's own plain-English summary of what the
  // command does — which makes the card readable, so forward it (plus cwd).
  const detail =
    command || (isMcp ? mcpDetail(tool, input.tool_input || {}) : "");
  const description = String((input.tool_input && input.tool_input.description) || "").slice(0, 300);

  // Even agent + risky action → pause for a human decision in Even.
  try {
    const reg = await call("/gate", {
      runId: process.env.EVEN_AGENT_RUN,
      // Which of its chats (or routine runs) is waiting for the answer.
      thread: process.env.EVEN_AGENT_THREAD || "",
      identity: process.env.EVEN_AGENT_IDENTITY || "",
      tool,
      command: detail,
      description,
      cwd: input.cwd || "",
      kind: gateKind,
    });
    const id = reg.gateId;
    if (!id) return decide("deny", "Even could not register the approval.");
    // The backend sets the wait window (configurable, default 30 min) so a human
    // can approve from a phone; fall back to ~10 min if it didn't say.
    const iters = Math.max(1, Math.floor((reg.timeoutMs || 600000) / 500));
    for (let i = 0; i < iters; i++) {
      const d = await call("/gate-poll", { id });
      if (d.decided) {
        if (!d.approved) return decide("deny", d.reason || "Denied by you in Even.");
        const updated =
          d.editedCommand && tool === "Bash"
            ? { ...(input.tool_input || {}), command: d.editedCommand }
            : undefined;
        return decide("allow", "", updated);
      }
      await sleep(500);
    }
    // Tell the bridge the wait elapsed so the gate becomes "expired" and the
    // relay can edit its card (best-effort; deny regardless).
    try {
      await call("/gate-expire", { id });
    } catch {
      /* best-effort */
    }
    return decide("deny", "Even gate timed out (no decision).");
  } catch {
    // Bridge unreachable (Even closed?) → fail closed on a risky command.
    return decide("deny", "Even is unavailable to approve this command.");
  }
}

main();
