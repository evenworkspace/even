// What the assistant did, told the way a person would: "I read 6 files,
// changed 3 and ran the tests. It took 1m 12s." Each part of the sentence
// knows the tool calls behind it, so the chat can open them
// (src/components/WorkSentence.tsx). Pure data, no DOM, no Tauri.

import type { ChatToolCall } from "@/lib/agentChat";
import { bareTool, toolWords } from "@/lib/assistantDisplay";
import { clip, fileName, filesOf, stepText, str, toolInput } from "@/lib/toolStep";

/** One part of the sentence, and which of the calls it stands for. */
export type WorkPart = { key: string; text: string; tools: number[] };

export type Work = {
  /** What is done: "read 6 files", "changed 3", "ran the tests". */
  parts: WorkPart[];
  /** The calls that did not work. */
  failed: number[];
  /** What it is doing now ("Running the tests"), and since when. */
  now: { text: string; tool: number; startedMs?: number } | null;
  /** How long the whole run took, when every end is known. */
  tookMs: number | null;
};

const MAX_PARTS = 4;
const MAX_STEP = 160;

// A test runner where a command begins: at the start, or after ; && || | or (.
const TESTS =
  /(?:^|[;&|(\n])\s*(?:\w+=\S+\s+)*(?:(?:npx|bunx|pnpm exec|yarn|uv run|poetry run|python3? -m)\s+)?(?:vitest|jest|pytest|unittest|playwright test|cargo (?:test|nextest)|go test|flutter test|dart test|swift test|dotnet test|rspec|phpunit|(?:npm|pnpm|yarn|bun)(?: run)? test)\b/;

type Kind = "read" | "search" | "change" | "tests" | "command" | "web" | "page" | "tool" | "other";

function kindOf(t: ChatToolCall): Kind {
  const n = bareTool(t.name);
  if (n === "Read") return "read";
  if (/^(Glob|Grep|LS)$/.test(n)) return "search";
  if (/^(Write|Edit|MultiEdit|NotebookEdit)$/.test(n)) return "change";
  if (n === "Bash") return TESTS.test(str(toolInput(t).command)) ? "tests" : "command";
  if (n === "WebSearch") return "web";
  if (n === "WebFetch") return "page";
  return toolWords(t.name) === "Used a tool" ? "tool" : "other";
}

const lower = (s: string) => s.charAt(0).toLowerCase() + s.slice(1);
/** The assistant speaks for itself here: "its journal" is "my journal". */
const mine = (s: string) => s.replace(/\bits\b/g, "my");

function countFiles(tools: ChatToolCall[]): { n: number; only: string } {
  const files = new Set<string>();
  let unnamed = 0;
  for (const t of tools) {
    const f = filesOf(t);
    if (!f.length) unnamed += 1;
    for (const p of f) files.add(p);
  }
  const n = files.size + unnamed;
  return { n, only: n === 1 && files.size === 1 ? fileName([...files][0]) : "" };
}

function partText(kind: Kind, tools: ChatToolCall[], afterFiles: boolean): string {
  const n = tools.length;
  switch (kind) {
    case "read":
    case "change": {
      const verb = kind === "read" ? "read" : "changed";
      const f = countFiles(tools);
      if (f.only) return `${verb} ${f.only}`;
      if (f.n === 1) return `${verb} a file`;
      // "read 6 files, changed 3"
      return afterFiles ? `${verb} ${f.n}` : `${verb} ${f.n} files`;
    }
    case "search":
      return "searched the files";
    case "tests":
      return "ran the tests";
    case "command":
      return n === 1 ? "ran a command" : `ran ${n} commands`;
    case "web":
      return "searched the web";
    case "page":
      return n === 1 ? "read a web page" : `read ${n} web pages`;
    case "tool":
      return n === 1 ? "used a tool" : `used ${n} tools`;
    default:
      return mine(lower(toolWords(tools[0].name)));
  }
}

const NOW: Record<string, string> = {
  Asked: "Asking",
  Attached: "Attaching",
  Checked: "Checking",
  Delegated: "Delegating",
  Drafted: "Drafting",
  Edited: "Editing",
  Filled: "Filling",
  Kept: "Keeping",
  Launched: "Launching",
  Looked: "Looking",
  Matched: "Matching",
  Messaged: "Messaging",
  Notified: "Notifying",
  Ran: "Running",
  Read: "Reading",
  Remembered: "Remembering",
  Removed: "Removing",
  Saved: "Saving",
  Scheduled: "Scheduling",
  Searched: "Searching",
  Set: "Setting",
  Showed: "Showing",
  Stopped: "Stopping",
  Switched: "Switching",
  Ticked: "Ticking",
  Tidied: "Tidying",
  Typed: "Typing",
  Updated: "Updating",
  Used: "Using",
};

/** What a call that still runs is doing: "Running the tests". */
export function doingNow(t: ChatToolCall): string {
  const file = filesOf(t);
  const name = file.length === 1 ? fileName(file[0]) : "";
  switch (kindOf(t)) {
    case "read":
      return `Reading ${name || "a file"}`;
    case "change":
      return `Changing ${name || "files"}`;
    case "search":
      return "Searching the files";
    case "tests":
      return "Running the tests";
    case "page":
      return "Reading a web page";
    default: {
      const words = toolWords(t.name);
      const [first, ...rest] = words.split(" ");
      return NOW[first] ? mine([NOW[first], ...rest].join(" ")) : "Working";
    }
  }
}

export const toolFailed = (t: ChatToolCall) => !!t.failed || !!t.errorText;
const ended = (t: ChatToolCall) => t.output !== undefined || !!t.errorText;

/** The sentence for a run of calls. `running`: the turn is still on it, so
 *  calls without a result are going now. */
export function describeWork(tools: ChatToolCall[], running = false): Work {
  let nowAt = -1;
  if (running) tools.forEach((t, i) => !ended(t) && (nowAt = i));
  const groups = new Map<string, { kind: Kind; tools: number[] }>();
  tools.forEach((t, i) => {
    if (running && !ended(t)) return;
    const kind = kindOf(t);
    const key = kind === "other" ? toolWords(t.name) : kind;
    const g = groups.get(key);
    if (g) g.tools.push(i);
    else groups.set(key, { kind, tools: [i] });
  });
  const all = [...groups.entries()];
  // "and did one more thing" says no more than naming it would.
  const shown = all.length > MAX_PARTS + 1 ? all.slice(0, MAX_PARTS) : all;
  let files = false;
  const parts: WorkPart[] = shown.map(([key, g]) => {
    const text = partText(g.kind, g.tools.map((i) => tools[i]), files);
    files = / files$/.test(text) && /^(read|changed) \d/.test(text);
    return { key, text, tools: g.tools };
  });
  const rest = all.slice(shown.length).flatMap(([, g]) => g.tools);
  if (rest.length) parts.push({ key: "rest", text: `did ${rest.length} more things`, tools: rest.sort((a, b) => a - b) });

  const timed = !running && tools.length > 0 && tools.every((t) => t.startedMs && t.endedMs);
  const took = timed ? Math.max(...tools.map((t) => t.endedMs!)) - Math.min(...tools.map((t) => t.startedMs!)) : null;
  return {
    parts,
    failed: tools.flatMap((t, i) => (toolFailed(t) ? [i] : [])),
    now: nowAt >= 0 ? { text: doingNow(tools[nowAt]), tool: nowAt, startedMs: tools[nowAt].startedMs } : null,
    tookMs: took,
  };
}

/** What goes before part `i` of `n`: "a, b and c". */
export const joiner = (i: number, n: number) => (i === 0 ? "" : i === n - 1 ? " and " : ", ");

/** "One step didn't work". */
export function failedText(failed: number, of: number): string {
  if (!failed) return "";
  if (of === 1) return "It didn't work";
  if (failed === of) return "None of it worked";
  return failed === 1 ? "One step didn't work" : `${failed} steps didn't work`;
}

/** The work as one title line, for the phone's activity row: "Read 6 files,
 *  changed 3 and ran the tests". */
export function workTitle(tools: ChatToolCall[]): string {
  const { parts } = describeWork(tools);
  const s = parts.map((p, i) => joiner(i, parts.length) + p.text).join("");
  return s.charAt(0).toUpperCase() + s.slice(1);
}

// ---- the small card over a word ----

export type PeekLine = { text: string; state: "done" | "failed" | "running" | null; /** The same step, this many times in a row. */ times?: number };
/** What the card shows: the steps behind the word, or, for a single one, the
 *  end of what came back. */
export type Peek = { title: string; lines: PeekLine[]; /** Steps left out. */ more: number; tookMs: number | null };

const PEEK_STEPS = 5;
const PEEK_OUTPUT = 4;
const PEEK_CHARS = 4000;
// eslint-disable-next-line no-control-regex
export const ANSI = /\x1b\[[0-9;?]*[A-Za-z]/g;

function outputLines(t: ChatToolCall): string[] {
  let raw = t.errorText || (typeof t.output === "string" ? t.output : "");
  // Data for a program, not lines to read.
  if (!raw || /^\s{0,20}[[{]/.test(raw)) return [];
  // Only an end of it is shown, so only that end is read: a log can be
  // megabytes.
  const command = /^(tests|command)$/.test(kindOf(t)) || toolFailed(t);
  raw = command ? raw.slice(-PEEK_CHARS) : raw.slice(0, PEEK_CHARS);
  // A progress bar rewrites its line: the last state is the one to show.
  const lines = raw
    .replace(ANSI, "")
    .split("\n")
    .map((l) => l.replace(/\r$/, "").split("\r").pop()!.trimEnd())
    .filter((l) => l.trim());
  return (command ? lines.slice(-PEEK_OUTPUT) : lines.slice(0, PEEK_OUTPUT)).map((l) => (l.length > MAX_STEP ? `${l.slice(0, MAX_STEP - 1)}…` : l));
}

export function peekAt(tools: ChatToolCall[], at: number[], title: string, running = false): Peek | null {
  const mineOnly = at.map((i) => tools[i]).filter(Boolean);
  if (!mineOnly.length) return null;
  const last = mineOnly[mineOnly.length - 1];
  const tookMs = mineOnly.every((t) => t.startedMs && t.endedMs) ? mineOnly.reduce((s, t) => s + t.endedMs! - t.startedMs!, 0) : null;
  if (mineOnly.length === 1) {
    const files = filesOf(last);
    const command = str(toolInput(last).command);
    const plain = (text: string): PeekLine => ({ text, state: null });
    let lines = outputLines(last).map(plain);
    if (files.length && !toolFailed(last)) lines = files.slice(0, PEEK_OUTPUT).map(plain);
    // Nothing came back (yet): the command itself.
    else if (!lines.length && command) lines = command.split("\n").filter((l) => l.trim()).slice(0, PEEK_OUTPUT).map((l) => plain(clip(l, MAX_STEP)));
    return { title: stepText(last), lines, more: 0, tookMs };
  }
  // From the end, so a long run costs no more than a short one to show.
  const lines: PeekLine[] = [];
  let left = mineOnly.length;
  for (; left > 0; left--) {
    const t = mineOnly[left - 1];
    const line: PeekLine = { text: stepText(t), state: toolFailed(t) ? "failed" : running && !ended(t) ? "running" : "done" };
    const next = lines[0];
    if (next && next.text === line.text && next.state === line.state) next.times = (next.times ?? 1) + 1;
    else if (lines.length === PEEK_STEPS) break;
    else lines.unshift(line);
  }
  return { title, lines, more: left, tookMs };
}
