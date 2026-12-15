// Even approval gate + flight recorder for OpenCode — mirrors ~/.even/even-gate.mjs
// (the Claude Code PreToolUse hook). For agents Even launched (EVEN_AGENT_RUN
// set), every tool call is recorded to the run's flight recording, and risky
// bash commands pause for a one-click approve/deny in the Even app / pager via
// the localhost bridge. Everything else passes straight through. Fail closed on
// a risky command if the bridge is unreachable.
//
// Installed to ~/.config/opencode/plugin/even-gate.ts by gates::install_gate_hook.
import { readFileSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"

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
]

// curl with a request body (POST/PUT) gates as possible exfiltration — UNLESS
// every URL in the command is the loopback Even bridge (agent-to-agent
// delegation posts there; the bridge is token-gated and its dangerous routes
// carry their own gates). Mirrors even-gate.mjs.
// Any upload: -d/--data*/--json, -F/--form, -T/--upload-file, or an explicit
// write method. wget's --post-*/--body-*/--method count the same.
const CURL_BODY =
  /\bcurl\b[^|;&]*(?:\s-[A-Za-z]*[dFT]\b|\s--(?:data(?:-[a-z]+)?|json|form(?:-string)?|upload-file)\b|\s(?:-X|--request)\s*['"]?(?:POST|PUT|PATCH|DELETE)\b)/i
const WGET_BODY = /\bwget\b[^|;&]*\s--(?:post-(?:file|data)|body-(?:file|data)|method)\b/i
const curlAllLocal = (cmd: string) => {
  const urls = cmd.match(/(?:https?:\/\/[^\s"']+|\$\{?EVEN_BROWSER_URL\}?[^\s"']*)/g) || []
  return (
    urls.length > 0 &&
    urls.every(
      (u) =>
        u.startsWith("$EVEN_BROWSER_URL") ||
        u.startsWith("${EVEN_BROWSER_URL}") ||
        /^https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\])(?:[:/]|$)/.test(u)
    )
  )
}
const riskyBash = (cmd: string) =>
  RISKY.some((r) => r.test(cmd)) || ((CURL_BODY.test(cmd) || WGET_BODY.test(cmd)) && !curlAllLocal(cmd))

const RISKY_MCP =
  /(?:^|_)(?:delete|drop|destroy|deploy|reset|truncate|execute_sql|apply_migration|merge_branch|pause|restore|forget|wipe)(?:_|$)/i

function endpoint() {
  let url = process.env.EVEN_BROWSER_URL
  let token = process.env.EVEN_BROWSER_TOKEN
  if (!url || !token) {
    try {
      const bridgeFile = process.env.EVEN_BRIDGE_FILE || join(homedir(), ".even", "bridge.json")
      const j = JSON.parse(readFileSync(bridgeFile, "utf8"))
      url = url || j.url
      token = token || j.token
    } catch {
      /* not found */
    }
  }
  return { url, token }
}

async function call(path: string, body: unknown, timeoutMs?: number) {
  const { url, token } = endpoint()
  if (!url || !token) throw new Error("no bridge")
  const res = await fetch(url + path, {
    method: "POST",
    headers: { "X-Even-Token": token, "Content-Type": "application/json" },
    body: JSON.stringify(body),
    // Only the fire-and-forget recording call passes a timeout. The gate
    // registration must not: a human decision is worth waiting for.
    signal: timeoutMs ? AbortSignal.timeout(timeoutMs) : undefined,
  })
  return res.json()
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms))

// Credential files are never readable or writable by an Even-launched agent,
// whatever the host permission block says. Defense in depth: if the native
// `permission` config were ever bypassed, the hook still fails closed here.
const SENSITIVE = [
  /(^|\/)\.env(\.|$)/,
  /(^|\/)\.ssh(\/|$)/,
  /(^|\/)\.aws(\/|$)/,
  /(^|\/)\.git-credentials$/,
  /(^|\/)\.netrc$/,
]

// The file-path argument of a tool call, if it names one. `edit`/`write`/`patch`
// carry a path; `read` carries a filePath; `list` a path. grep matches a regex,
// not a path, so it is governed by the host permission block instead.
function filePathOf(tool: string, args: any): string {
  if (tool === "read") return String(args?.filePath || args?.file_path || "")
  if (tool === "edit" || tool === "write" || tool === "patch" || tool === "apply_patch")
    return String(args?.filePath || args?.file_path || args?.path || "")
  if (tool === "list") return String(args?.path || "")
  return ""
}

const sensitiveHit = (p: string) => !!p && SENSITIVE.some((r) => r.test(p))

// Exact-argv shell allowlist (defense in depth on top of opencode's `bash`
// permission block). `EVEN_AGENT_BASH_MODE` is set by Even at launch:
//   "deny"      -> no shell at all
//   "allowlist" -> only commands matching an entry in EVEN_AGENT_BASH_ALLOW
//   anything else -> fall back to the risky-pattern gate below
function globMatch(pattern: string, value: string): boolean {
  // Shell-command patterns are word sequences with `*` wildcards. Escape regex
  // metacharacters, then translate `*` to `.*` and `?` to `.`.
  const rx = pattern
    .replace(/[.+^${}()|[\]\\]/g, "\\$&")
    .replace(/\*/g, ".*")
    .replace(/\?/g, ".")
  return new RegExp(`^${rx}$`).test(value.trim())
}

function bashVerdict(command: string): "ok" | "deny" {
  const mode = process.env.EVEN_AGENT_BASH_MODE || ""
  if (mode === "deny") return "deny"
  if (mode === "allowlist") {
    const allow = (process.env.EVEN_AGENT_BASH_ALLOW || "").split("\n").filter(Boolean)
    return allow.some((p) => globMatch(p, command)) ? "ok" : "deny"
  }
  return "ok" // no explicit mode: the risky-pattern gate below still applies
}

export const EvenGate = async () => {
  return {
    "tool.execute.before": async (input: any, output: any) => {
      // Non-Even opencode sessions: defer to the normal permission flow.
      if (!process.env.EVEN_AGENT_RUN) return

      const tool = String(input?.tool || "")
      const args = (output && output.args) || {}
      const command = String(args.command || "")

      // Fail closed BEFORE anything else: a credential path is never touched,
      // and a shell command must be allow-listed when Even supplied a list.
      const path = filePathOf(tool, args)
      if (sensitiveHit(path)) {
        throw new Error("Even denied access to a credential path.")
      }
      if (tool === "bash" && bashVerdict(command) === "deny") {
        throw new Error("Even denied a command that is not in this agent's allowlist.")
      }

      // Helper permissions: a helper (pane run "run-N") declared its folders,
      // shell, web and Even tools up front. Even checks the call and asks the
      // human when it is outside that set (this blocks while the card waits);
      // bypass mode never widens it. Even's own MCP tools are checked by the
      // Even MCP servers, so they are skipped here.
      const run = process.env.EVEN_AGENT_RUN || ""
      if (run.startsWith("run-") && !/^even(?:-memory|-connect)?_/.test(tool)) {
        let guard: any = null
        try {
          guard = await call("/helper/guard", {
            runId: run,
            identity: process.env.EVEN_AGENT_IDENTITY || "",
            tool,
            input: args,
            cwd: process.cwd(),
          })
        } catch {
          guard = null // bridge down: the posture below still applies
        }
        if (guard && guard.decision === "deny") {
          throw new Error(guard.reason || "Outside this helper's permissions.")
        }
        if (guard && guard.decision === "allow" && guard.asked) return
      }

      const risky = tool === "bash" ? riskyBash(command) : RISKY_MCP.test(tool)

      // Flight recorder: record NATIVE tool calls (bash, read, write, ...) so an
      // OpenCode run's replay shows what it actually did. Even's own MCP tools
      // are skipped here because the MCP servers record them at the boundary,
      // which covers every provider; OpenCode names those `<server>_<tool>`,
      // i.e. `even_*` and `even-connect_*`. Bounded and never fatal, so
      // recording can neither slow nor fail a tool call.
      const isEvenMcp = /^even(-connect)?_/.test(tool)
      if (!isEvenMcp) try {
        await call(
          "/recording/tool",
          {
            runId: process.env.EVEN_AGENT_RUN,
            name: tool,
            summary: (command || JSON.stringify(args)).slice(0, 600),
            risky,
          },
          1500,
        )
      } catch {
        /* recording is best-effort */
      }

      if (!risky) return

      const detail = command || JSON.stringify(args).slice(0, 600)
      const description = String(args.description || "").slice(0, 300)

      let reg: any
      try {
        reg = await call("/gate", {
          runId: process.env.EVEN_AGENT_RUN,
          identity: process.env.EVEN_AGENT_IDENTITY || "",
          tool,
          command: detail,
          description,
          cwd: "",
        })
      } catch {
        throw new Error("Even is unavailable to approve this command.")
      }
      const id = reg && reg.gateId
      if (!id) throw new Error("Even could not register the approval.")

      for (let i = 0; i < 1200; i++) {
        // up to ~10 min waiting for a human decision
        let d: any
        try {
          d = await call("/gate-poll", { id })
        } catch {
          throw new Error("Even is unavailable to approve this command.")
        }
        if (d.decided) {
          if (d.approved) return
          throw new Error(d.reason || "Denied by you in Even.")
        }
        await sleep(500)
      }
      throw new Error("Even gate timed out (no decision).")
    },
  }
}
