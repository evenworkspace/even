// Starting a coding agent in a terminal: which options it takes (the registry,
// codingAgents.json), the command they make, the options last used in each
// project, and the starts people save under a name of their own.
import { useSyncExternalStore } from "react";
import { agentSpec, CODING_AGENTS, type CodingAgent } from "@/lib/codingAgents";

export type AgentOption = {
  id: string;
  label: string;
  /** Its short name while it is on ("Doesn't ask"). */
  on?: string;
  args: string[];
  /** The values to pick from; without it the option is a switch. */
  pick?: string[];
  /** The values come from the agent's own list of models. */
  models?: boolean;
  /** Only when starting, never on a terminal that runs. */
  start?: boolean;
  /** Turning it on turns these off, and the other way round. */
  unless?: string[];
  /** Lets the agent change things without asking. */
  risk?: boolean;
};

/** true for a switch that is on, the value for a list. */
export type Values = Record<string, string | true>;
export type Setup = { agent: string; values: Values; extra: string };
export type Start = Setup & {
  id: string;
  name: string;
  /** The project it belongs to; every project without one. */
  project?: string;
};

export const optionsOf = (agent: string): AgentOption[] => agentSpec(agent)?.options ?? [];
const isPick = (o: AgentOption) => !!(o.pick || o.models);

/** The agents the + menu starts: installed, and able to run in a terminal. */
export const startable = (installed: ReadonlySet<string>): CodingAgent[] =>
  CODING_AGENTS.filter((a) => installed.has(a.id) && a.capabilities.launch);

// A value ends up in a command line: names of models and levels only.
const SAFE = /^[A-Za-z0-9][A-Za-z0-9._:/@+[\]-]*$/;
const fill = (args: string[], v: string) => args.map((a) => a.replace("{}", v));

/** Turn one option on (true or a value) or off (""), and off what can't be on with it. */
export function withOption(agent: string, values: Values, id: string, v: string | boolean): Values {
  const next = { ...values };
  delete next[id];
  if (v === false || v === "") return next;
  next[id] = v;
  for (const o of optionsOf(agent))
    if (o.id !== id && (o.unless?.includes(id) || optionsOf(agent).find((x) => x.id === id)?.unless?.includes(o.id))) delete next[o.id];
  return next;
}

export type Chat = { how: "session" | "latest" | "pick" | "new"; session?: string | null };

/** The command a setup makes. `chat`: open this chat again instead of what the
 *  setup says about the last one. */
export function commandFor(s: Setup, chat?: Chat): string {
  const spec = agentSpec(s.agent);
  if (!spec) return "";
  const first: string[] = [];
  const rest: string[] = [];
  for (const o of spec.options ?? []) {
    const v = s.values[o.id];
    if (v === undefined || (chat && o.start)) continue;
    if (isPick(o) ? typeof v !== "string" || !SAFE.test(v) : v !== true) continue;
    // `codex resume --last`: a subcommand comes before every flag.
    (o.args[0].startsWith("-") ? rest : first).push(...fill(o.args, String(v)));
  }
  if (chat && chat.how !== "new") {
    const r = spec.resume ?? {};
    const args = (chat.how === "session" && chat.session && r.session) || (chat.how === "pick" && r.pick) || r.latest || [];
    first.push(...fill(args, quote(chat.session ?? "")));
  }
  return [spec.bin, ...first, ...rest, s.extra.trim()].filter(Boolean).join(" ");
}

const quote = (v: string) => (SAFE.test(v) || /^[\w/.:@%+,-][\w/.:@%+,=-]*$/.test(v) ? v : `'${v.replace(/'/g, `'\\''`)}'`);

/** Where an option sits in a command line, and its value. */
function find(o: AgentOption, argv: string[]): { at: number; n: number; value: string | true } | null {
  for (let i = 0; i < argv.length; i++) {
    let value = "";
    const hit = o.args.every((a, n) => {
      const got = argv[i + n] ?? "";
      if (!a.includes("{}")) return got === a;
      const [before, after] = a.split("{}");
      if (!got.startsWith(before) || !got.endsWith(after)) return false;
      value = got.slice(before.length, got.length - after.length);
      return !!value;
    });
    if (hit && (!isPick(o) || SAFE.test(value))) return { at: i, n: o.args.length, value: isPick(o) ? value : true };
    // `--effort=high` is `--effort high`.
    if (o.args.length !== 2 || !argv[i].startsWith(`${o.args[0]}=`)) continue;
    const joined = argv[i].slice(o.args[0].length + 1);
    if (isPick(o) ? o.args[1] === "{}" && SAFE.test(joined) : joined === o.args[1]) return { at: i, n: 1, value: isPick(o) ? joined : true };
  }
  return null;
}

/** What a running agent was started with, read back from its command line:
 *  the options Even knows, the flags it does not (so a restart keeps them),
 *  and what is left out because it may be a prompt that would run again. */
export function readCommand(agent: string, argv: string[]): Setup & { left: string[] } {
  const rest = [...argv];
  // The program itself, and the script when Node runs it.
  rest.splice(0, /(^|[\\/])(node|bun)(\.exe)?$/.test(rest[0] ?? "") ? 2 : 1);
  const values: Values = {};
  const r = agentSpec(agent)?.resume;
  // Which chat it was in is not an option of the next start.
  for (const args of [r?.session, r?.latest, r?.pick])
    if (args) {
      const f = find({ id: "chat", label: "", args, models: args.some((a) => a.includes("{}")) }, rest);
      if (f) rest.splice(f.at, f.n);
    }
  for (const o of optionsOf(agent)) {
    const f = find(o, rest);
    if (!f) continue;
    rest.splice(f.at, f.n);
    if (!o.start) values[o.id] = f.value;
  }
  const extra: string[] = [];
  const left: string[] = [];
  for (let i = 0; i < rest.length; i++) {
    if (!rest[i].startsWith("-")) {
      left.push(rest[i]);
      continue;
    }
    const value = rest[i + 1];
    if (value === undefined || value.startsWith("-")) extra.push(quote(rest[i]));
    else {
      // Text with spaces after a flag is its value or a prompt; nobody can tell.
      (/\s/.test(value) ? left : extra).push(/\s/.test(value) ? rest[i] : `${quote(rest[i])} ${quote(value)}`);
      i++;
    }
  }
  return { agent, values, extra: extra.join(" "), left: left.filter((l) => l.startsWith("-")) };
}

export const readArgs = (agent: string, argv: string[]): Values => readCommand(agent, argv).values;

/** "Doesn't ask, effort high", or "Asks first" when nothing is set. */
export function describe(s: Pick<Setup, "agent" | "values" | "extra">): string {
  const parts = optionsOf(s.agent).flatMap((o) => {
    const v = s.values[o.id];
    if (v === undefined) return [];
    return [isPick(o) ? (o.models ? String(v) : `${o.label.toLowerCase()} ${v}`) : (o.on ?? o.label)];
  });
  if (s.extra.trim()) parts.push(s.extra.trim());
  const text = parts.join(", ");
  return text ? text[0].toUpperCase() + text.slice(1) : "Asks first";
}

// ---- what is kept ----

const KEY = "even.starts.v1";
const MAX_PROJECTS = 100;
type Kept = { saved: Start[]; last: Record<string, Record<string, { values: Values; extra: string }>> };

export function parseKept(raw: string | null): Kept {
  const none: Kept = { saved: [], last: {} };
  try {
    const v = JSON.parse(raw || "{}") as Partial<Kept>;
    const saved = Array.isArray(v.saved) ? v.saved.filter((s) => s && typeof s.id === "string" && typeof s.name === "string" && !!agentSpec(s.agent)) : [];
    return {
      saved: saved.map((s) => ({ ...s, values: s.values ?? {}, extra: typeof s.extra === "string" ? s.extra : "" })),
      last: v.last && typeof v.last === "object" && !Array.isArray(v.last) ? v.last : {},
    };
  } catch {
    return none;
  }
}

let kept: Kept | null = null;
const subs = new Set<() => void>();
function get(): Kept {
  if (kept) return kept;
  let raw: string | null = null;
  try {
    raw = localStorage.getItem(KEY);
  } catch {
    /* nothing kept */
  }
  return (kept = parseKept(raw));
}
function put(next: Kept) {
  kept = next;
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    /* no room: it holds until Even is closed */
  }
  subs.forEach((f) => f());
}

export const useStarts = () =>
  useSyncExternalStore(
    (f) => {
      subs.add(f);
      return () => void subs.delete(f);
    },
    get,
    get,
  );

/** The options last used for this agent in this project. */
export function lastSetup(agent: string, project: string | undefined, from: Kept = get()): Setup {
  const was = from.last[project ?? "~"]?.[agent];
  // "Continue the last chat" is for one start, not every one after it.
  const values = { ...was?.values };
  for (const o of optionsOf(agent)) if (o.start) delete values[o.id];
  return { agent, values, extra: was?.extra ?? "" };
}

export function rememberSetup(s: Setup, project: string | undefined) {
  const k = project ?? "~";
  const { [k]: was, ...others } = get().last;
  // Newest last, so the oldest projects are the ones let go.
  const last = Object.fromEntries([...Object.entries(others), [k, { ...was, [s.agent]: { values: s.values, extra: s.extra } }]].slice(-MAX_PROJECTS));
  put({ ...get(), last });
}

export const listStarts = (project?: string): Start[] => get().saved.filter((s) => !s.project || s.project === project);

export function saveStart(s: Omit<Start, "id"> & { id?: string }): Start {
  const start: Start = { ...s, name: s.name.trim().slice(0, 60), id: s.id ?? Math.random().toString(36).slice(2, 10) };
  const at = get().saved.findIndex((x) => x.id === start.id);
  const saved = at < 0 ? [...get().saved, start] : get().saved.map((x) => (x.id === start.id ? start : x));
  put({ ...get(), saved });
  return start;
}

export const removeStart = (id: string) => put({ ...get(), saved: get().saved.filter((s) => s.id !== id) });

/** A saved start by its id or its name, whatever the capitals. */
export const findStart = (q: string): Start | undefined => {
  const want = q.trim().toLowerCase();
  return get().saved.find((s) => s.id === q) ?? get().saved.find((s) => s.name.toLowerCase() === want);
};

/** Window event: start this agent in a new terminal (App does it). */
export const START_AGENT = "even:start-agent";
export type StartRequest = { setup: Setup; folder?: string };
export const requestStart = (detail: StartRequest) => window.dispatchEvent(new CustomEvent(START_AGENT, { detail }));

/** Window event: the user wants an agent to do this; they pick which one. */
export const GIVE_TASK = "even:give-task";
export const giveTask = (task: string) => window.dispatchEvent(new CustomEvent(GIVE_TASK, { detail: task }));
