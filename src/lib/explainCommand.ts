// Plain-English rendering of a gated agent action for the approval card. The
// agent's own `description` (when present) is the best headline; this module
// covers the rest: a readable summary per command, and risk labels that are
// ALWAYS derived here (never trusted from the agent, which could understate).

export type CommandExplanation = {
  /** One-line plain-English summary of what the action does. */
  summary: string;
  /** Per-step lines when the command chains several steps (empty for one step). */
  steps: string[];
  /** Short risk labels, e.g. "Deletes files". Empty when nothing flagged. */
  risks: string[];
};

/** Split a shell command into top-level steps on && || ; | (quote-aware). */
export function splitSteps(command: string): string[] {
  const steps: string[] = [];
  let cur = "";
  let quote: '"' | "'" | "`" | null = null;
  for (let i = 0; i < command.length; i++) {
    const c = command[i];
    if (quote) {
      cur += c;
      if (c === quote && command[i - 1] !== "\\") quote = null;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      quote = c;
      cur += c;
      continue;
    }
    const two = command.slice(i, i + 2);
    if (two === "&&" || two === "||") {
      steps.push(cur);
      cur = "";
      i++;
      continue;
    }
    if (c === ";" || c === "|") {
      steps.push(cur);
      cur = "";
      continue;
    }
    cur += c;
  }
  steps.push(cur);
  return steps.map((s) => s.trim()).filter(Boolean);
}

/** Rough tokenization of one step (quote-aware, quotes stripped). */
function tokens(step: string): string[] {
  const out: string[] = [];
  const re = /"((?:\\.|[^"\\])*)"|'([^']*)'|(\S+)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(step))) out.push(m[1] ?? m[2] ?? m[3]);
  return out;
}

const shorten = (s: string, n = 80) => (s.length > n ? s.slice(0, n - 1) + "…" : s);

/** Hostname of the first URL-looking arg, if any. */
function firstHost(args: string[]): string | null {
  for (const a of args) {
    const m = /^(?:https?:\/\/)?([a-z0-9.-]+\.[a-z]{2,})(?:[/:?]|$)/i.exec(a);
    if (m) return m[1];
  }
  return null;
}

/** Explain one step. Returns null for steps we have no special wording for. */
function explainStep(step: string): string | null {
  const t = tokens(step);
  if (!t.length) return null;
  // Peel prefixes that wrap the real command.
  if (t[0] === "sudo") {
    const inner = explainStep(step.replace(/^\s*sudo\s+/, ""));
    return `As administrator: ${inner ?? shorten(step)}`;
  }
  if (t[0] === "cd") return `Go to folder ${t[1] ?? ""}`.trim();
  if (t[0] === "env" || /^[A-Z_][A-Z0-9_]*=/.test(t[0])) {
    const rest = t.findIndex((x) => !/^[A-Z_][A-Z0-9_]*=/.test(x) && x !== "env");
    if (rest > 0) return explainStep(tokens(step).slice(rest).join(" "));
  }

  const bin = t[0];
  const args = t.slice(1);
  const flags = args.filter((a) => a.startsWith("-"));
  const rest = args.filter((a) => !a.startsWith("-"));

  if (bin === "git") {
    const sub = rest[0];
    const force = flags.some((f) => f === "-f" || f.startsWith("--force"));
    if (sub === "push")
      return force
        ? `Force-push commits to ${rest[1] ?? "the remote"} (overwrites remote history)`
        : `Push commits to ${rest[1] ?? "the remote repository"}`;
    if (sub === "commit") {
      const mi = args.indexOf("-m");
      const msg = mi >= 0 ? args[mi + 1] : undefined;
      return msg ? `Create a commit: "${shorten(msg, 60)}"` : "Create a commit";
    }
    if (sub === "reset" && flags.includes("--hard"))
      return "Discard ALL uncommitted changes (hard reset)";
    if (sub === "clean") return "Delete untracked files from the repository";
    if (sub === "checkout" || sub === "switch") return `Switch to ${rest[1] ?? "another branch"}`;
    return `Run git ${sub ?? ""}`.trim();
  }
  if (bin === "rm") {
    const recursive = flags.some((f) => /r/.test(f));
    const targets = rest.length ? rest.map((r) => shorten(r, 50)).join(", ") : "files";
    return recursive
      ? `Permanently delete ${targets} and everything inside`
      : `Delete ${targets}`;
  }
  if (bin === "npm" || bin === "pnpm" || bin === "yarn" || bin === "bun") {
    const sub = rest[0];
    if (sub === "publish") return `Publish the package to the ${bin} registry (public)`;
    if (sub === "install" || sub === "i" || sub === "add")
      return rest.length > 1
        ? `Install package${rest.length > 2 ? "s" : ""}: ${rest.slice(1).join(", ")}`
        : "Install project dependencies";
    if (sub === "run") return `Run the "${rest[1] ?? ""}" script`;
    if (sub === "test") return "Run the test suite";
    return `Run ${bin} ${sub ?? ""}`.trim();
  }
  if (bin === "npx") return `Run the ${rest[0] ?? ""} tool`.trim();
  if (bin === "curl" || bin === "wget") {
    const host = firstHost(args) ?? "a URL";
    const sends = flags.some((f) => /^-[A-Za-z]*d/.test(f) || f.startsWith("--data") || f === "-X");
    return sends ? `Send a web request to ${host}` : `Download from ${host}`;
  }
  if (bin === "gh") {
    const area = rest[0];
    const verb = rest[1];
    if (area === "pr" && verb === "create") return "Open a GitHub pull request";
    if (area === "pr" && verb === "merge") return "Merge a GitHub pull request";
    if (area === "release") return "Manage a GitHub release (public)";
    if (area === "repo" && verb === "delete") return "DELETE a GitHub repository";
    return `Run GitHub CLI: gh ${[area, verb].filter(Boolean).join(" ")}`;
  }
  if (bin === "kubectl" || bin === "helm" || bin === "terraform")
    return `Change live infrastructure (${bin} ${rest[0] ?? ""})`;
  if (bin === "docker" || bin === "docker-compose")
    return `Run Docker: ${[rest[0], rest[1]].filter(Boolean).join(" ")}`;
  if (bin === "chmod")
    return flags.includes("-R")
      ? `Change permissions on ${rest[0] ?? "files"} and everything inside`
      : `Change permissions on ${rest.join(", ") || "files"}`;
  if (bin === "mv") return `Move ${rest[0] ?? "a file"} to ${rest[1] ?? "a new location"}`;
  if (bin === "cp") return `Copy ${rest[0] ?? "a file"} to ${rest[1] ?? "a new location"}`;
  if (bin === "mkdir") return `Create folder ${rest.join(", ")}`;
  if (bin === "kill" || bin === "pkill" || bin === "killall")
    return `Stop the ${rest.join(", ") || "target"} process`;
  return null;
}

/** Risk labels for the whole command. Derived locally, never from the agent. */
export function commandRisks(command: string): string[] {
  const risks: string[] = [];
  const add = (r: string) => {
    if (!risks.includes(r)) risks.push(r);
  };
  if (/\brm\s+-[a-zA-Z]*[rf]/.test(command) || /\bgit\s+clean\b/.test(command))
    add("Deletes files");
  if (/\bgit\s+reset\s+--hard\b/.test(command)) add("Discards local changes");
  if (/\bgit\s+push\b[^&|;]*(--force|-f\b)/.test(command)) add("Overwrites remote history");
  else if (/--force\b/.test(command)) add("Uses --force");
  if (/\bsudo\b/.test(command)) add("Runs as administrator");
  if (/\b(?:npm|yarn|pnpm|bun)\s+publish\b/.test(command)) add("Publishes publicly");
  if (/\bgh\s+release\b/.test(command)) add("Publishes publicly");
  if (/\bgh\s+repo\s+delete\b/.test(command)) add("Deletes a repository");
  if (/\bcurl\b[^|]*\s-[A-Za-z]*d\b/.test(command) || /\bcurl\b[^|]*--data/.test(command))
    add("Sends data to the internet");
  if (/\b(?:curl|wget)\b[^|;&]*\|\s*(?:ba|z|fi)?sh\b/.test(command))
    add("Runs a downloaded script");
  if (/\b(?:kubectl|helm|terraform|deploy)\b/.test(command)) add("Changes live infrastructure");
  if (/\bchmod\s+-R\b/.test(command)) add("Changes permissions recursively");
  if (/>\s*\/dev\/sd/.test(command)) add("Writes directly to a disk device");
  return risks;
}

/** "mcp__github__create_pull_request" → "GitHub: create pull request". */
function explainMcpTool(tool: string): string {
  const parts = tool.split("__").filter(Boolean); // ["mcp", server, name]
  const server = parts[1] ?? "";
  const name = (parts[2] ?? parts[1] ?? tool).replace(/[_-]+/g, " ").trim();
  const serverPretty = server === "github" ? "GitHub" : server.replace(/[_-]+/g, " ");
  return serverPretty && parts[2] ? `${serverPretty}: ${name}` : name;
}

/** Explain a gated action for the approval card. `tool` is the Claude Code
 *  tool name (Bash, mcp__server__tool, …); `command` is the Bash command or,
 *  for MCP tools, a JSON rendering of the arguments. */
export function explainCommand(tool: string, command: string): CommandExplanation {
  if (tool.startsWith("mcp__")) {
    return { summary: `Use the tool ${explainMcpTool(tool)}`, steps: [], risks: [] };
  }
  if (tool !== "Bash" && tool !== "") {
    return { summary: `Use the ${tool} tool`, steps: [], risks: [] };
  }
  const parts = splitSteps(command);
  const explained = parts.map((s) => explainStep(s) ?? `Run: ${shorten(s, 60)}`);
  const risks = commandRisks(command);
  if (explained.length === 0) return { summary: "Run a command", steps: [], risks };
  if (explained.length === 1) return { summary: explained[0], steps: [], risks };
  // Headline = the most consequential step: prefer a risky one, else the last.
  const riskyIdx = parts.findIndex((p) => commandRisks(p).length > 0);
  const summary = explained[riskyIdx >= 0 ? riskyIdx : explained.length - 1];
  return { summary, steps: explained, risks };
}
