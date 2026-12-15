// One tool call as a line worth reading: "Opened github.com/pulls", "Read
// terminal 2", "Added the to-do “Ship it”". Every tool says what it worked on;
// one this file does not know is read from its own name ("list_invoices" is
// "Listed invoices"), so no step is only "Used Even". Pure data.

import type { ChatToolCall } from "@/lib/agentChat";

type Input = Record<string, unknown>;

const MAX_STEP = 160;
const MAX_NAME = 40;

/** A call's input as fields. A plain string (a shell command from Codex or
 *  OpenCode) is its `command`. */
export function toolInput(t: ChatToolCall): Input {
  let v = t.input;
  if (typeof v === "string") {
    try {
      const parsed: unknown = JSON.parse(v);
      v = typeof parsed === "object" ? parsed : { command: v };
    } catch {
      v = { command: v };
    }
  }
  if (Array.isArray(v)) return { changes: v };
  return v && typeof v === "object" ? (v as Input) : {};
}

export const str = (v: unknown): string => (typeof v === "string" ? v : typeof v === "number" ? String(v) : "");

export function clip(s: string, max: number): string {
  // Cut before tidying: a script can be megabytes.
  const t = s.slice(0, max * 4).replace(/\s+/g, " ").trim();
  return t.length > max ? `${t.slice(0, max - 1)}…` : t;
}

export const fileName = (p: string) => clip(p.split(/[/\\]/).filter(Boolean).pop() ?? p, MAX_NAME);

/** The files a call read or changed. */
export function filesOf(t: ChatToolCall): string[] {
  const i = toolInput(t);
  const one = str(i.file_path) || str(i.filePath) || str(i.notebook_path) || str(i.path);
  if (one) return [one];
  // Codex sends one change per file.
  if (Array.isArray(i.changes)) return i.changes.map((c) => str((c as Input | null)?.path)).filter(Boolean);
  return [];
}

/** "mcp__even__browser_click" is tool "browser_click" of server "even". */
function nameOf(name: string): { tool: string; server: string } {
  const m = /^mcp__(.+?)__(.+)$/.exec(name);
  if (!m) return { tool: name, server: "" };
  return { tool: m[2], server: m[1].replace(/^evenpkg_[0-9a-f]+_[0-9a-f]+_/, "").replace(/^claude_ai_/, "").replace(/[_-]+/g, " ") };
}

const q = (v: unknown, max = 90) => (str(v) ? `“${clip(str(v), max)}”` : "");
/** A page's address without the parts nobody reads, or that may hold a key. */
function page(v: unknown): string {
  const s = str(v);
  try {
    const u = new URL(s);
    if (u.protocol === "file:") return fileName(decodeURIComponent(u.pathname));
    return clip(u.host.replace(/^www\./, "") + (u.pathname === "/" ? "" : u.pathname), 90);
  } catch {
    return clip(s.split(/[?#]/)[0], 90);
  }
}
/** "Read" + "a.ts" when there is one, else the plain words. */
const or = (with_: string, what: string, plain: string) => (what ? `${with_} ${what}` : plain);
/** The name inside a selector: `div[data-testid="reply"]` is “reply”. */
function selectorName(v: unknown): string {
  const s = str(v).slice(0, 400);
  if (!s) return "";
  const named =
    /:(?:has-text|text|contains)\(["']?([^"')]+)/.exec(s) ??
    /\[(?:aria-label|data-testid|data-even-ui|name|placeholder|title|alt)[*^$~|]?=["']?([^"'\]]+)/.exec(s) ??
    /#([\w-]+)(?!.*#)/.exec(s);
  return named ? q(named[1].replace(/([a-z])([A-Z])/g, "$1 $2").replace(/[_-]+/g, " "), 60) : clip(s, 60);
}
const spot = (i: Input) => (str(i.selector) ? selectorName(i.selector) : str(i.x) && str(i.y) ? `the spot ${str(i.x)}, ${str(i.y)}` : "");
/** The first line that says something, of a script or a command. */
const firstLine = (v: unknown) => clip(str(v).slice(0, 2000).split("\n").map((l) => l.trim()).find((l) => l && !/^(\/\/|#|\/\*)/.test(l)) ?? "", 100);

type Rule = [RegExp, (i: Input, m: RegExpExecArray) => string];

// What is typed into a page is left out: it can be private. The opened step
// has it.
const RULES: Rule[] = [
  // the browser and apps
  [/^(browser|app)_(navigate|open_tab)$/, (i) => or("Opened", page(i.url), "Opened a page")],
  [/^(browser|app)_eval$/, (i, m) => or(`Ran a script in the ${m[1] === "app" ? "app" : "page"}:`, firstLine(str(i.js).slice(0, 2000).replace(/^\s*\(?\s*(?:async\s*)?(?:function\s*\w*\s*\(\)\s*\{|\(\)\s*=>\s*\{?)\s*(?:return\s+)?/, "")), "Ran a script in the page")],
  [/^(browser|app)_click$/, (i) => or("Clicked", spot(i), "Clicked on the page")],
  [/^(browser|app)_hover$/, (i) => or("Pointed at", spot(i), "Pointed at the page")],
  [/^(browser|app)_type$/, (i) => or("Typed into", selectorName(i.selector), "Typed into the page")],
  [/^(browser|app)_press_key$/, (i) => or("Pressed", [...(Array.isArray(i.modifiers) ? i.modifiers.map(str) : []), str(i.key)].filter(Boolean).join(" + "), "Pressed a key")],
  [/^(browser|app)_upload$/, (i) => or("Uploaded", str(i.path) && fileName(str(i.path)), "Uploaded a file")],
  [/^(browser|app)_drag$/, () => "Dragged something on the page"],
  [/^(browser|app)_reload$/, (_, m) => (m[1] === "app" ? "Reloaded the app" : "Reloaded the page")],
  [/^(browser|app)_screenshot$/, (_, m) => (m[1] === "app" ? "Took a picture of the app" : "Took a picture of the page")],
  [/^browser_list_tabs$/, () => "Listed the open tabs"],
  [/^(browser|app)_info$/, (_, m) => (m[1] === "app" ? "Checked the app" : "Checked which page is open")],
  // Even
  [/^even_workspace$/, (i) => or("Looked at your workspace:", Array.isArray(i.sections) ? clip(i.sections.map(str).join(", "), 80) : "", "Looked at your workspace")],
  [/^even_terminal_read$/, (i) => or("Read what is in terminal", str(i.paneId), "Read a terminal")],
  [/^even_run_in_pane$/, (i) => or(`Typed in terminal ${str(i.paneId)}:`.replace(" :", ":"), firstLine(i.text), "Typed in a terminal")],
  [/^even_focus_pane$/, (i) => or("Went to terminal", str(i.paneId), "Went to a terminal")],
  [/^even_focus_section$/, (i) => or("Opened the", str(i.section) && `${str(i.section)} panel`, "Opened a panel")],
  [/^even_command$/, (i) => (str(i.id) ? `Ran Even's command ${str(i.id).replace(/[-_]/g, " ")}` : or("Looked for a command:", q(i.search), "Listed Even's commands"))],
  [/^even_ui_snapshot$/, () => "Looked at what is on Even's screen"],
  [/^even_ui_click$/, (i) => or("Clicked in Even:", spot(i), "Clicked in Even")],
  [/^even_ui_type$/, (i) => or("Typed in Even:", selectorName(i.selector), "Typed in Even")],
  [/^even_ui_key$/, (i) => or("Pressed", str(i.key) && `${str(i.key)} in Even`, "Pressed a key in Even")],
  [/^even_(launch_agent|agent_invoke)$/, (i, m) => {
    const who = str(i.agentId) || str(i.install_id) || "an agent";
    return or(`${m[1] === "launch_agent" ? "Started" : "Asked"} ${clip(who, MAX_NAME)}:`, q(i.task || i.prompt), `${m[1] === "launch_agent" ? "Started" : "Asked"} ${clip(who, MAX_NAME)}`);
  }],
  [/^even_todo_(add|update|remove|list)$/, (i, m) => {
    if (m[1] === "list") return "Read your to-do list";
    if (m[1] === "add") return or("Added the to-do", q(i.title), "Added a to-do");
    if (m[1] === "remove") return "Removed a to-do";
    const to = i.done === true || /^(done|completed)$/.test(str(i.status)) ? " as done" : str(i.status) ? ` as ${str(i.status).replace(/_/g, " ")}` : "";
    return to ? `Marked the to-do ${q(i.title)}`.trim() + to : or("Updated the to-do", q(i.title), "Updated a to-do");
  }],
  [/^even_docker_exec$|^even_computer_exec$/, (i) => or("Ran in", str(i.id) && `${str(i.id)}: ${firstLine(Array.isArray(i.cmd) ? i.cmd.map(str).join(" ") : i.cmd)}`, "Ran a command inside")],
  [/^even_secret_request$/, (i) => or("Used a saved key on", page(i.url), "Used a saved key")],
  [/^even_card_fill$/, (i) => or("Filled in a card for", [str(i.amount), str(i.currency), str(i.merchant) && `at ${str(i.merchant)}`].filter(Boolean).join(" "), "Filled in a card")],
  [/^even_login_fill$/, () => "Filled in a saved login"],
  [/^even_totp_fill$/, () => "Filled in a one-time code"],
  [/^even_totp_save$/, (i) => or("Saved the one-time codes for", str(i.site), "Saved one-time codes")],
  [/^even_identity_fill$/, () => "Filled in your details"],
  [/^even_clipboard_write$/, () => "Copied something for you"],
  [/^even_open_code$/, (i) => or("Opened", str(i.path) && fileName(str(i.path)), "Opened the code view")],
  [/^even_ask_assistant$/, (i) => or("Asked the assistant", q(i.message), "Asked the assistant")],
  [/^even_agents_list$/, () => "Listed the agents on this computer"],
  [/^even_agent_(catalog|parse_manifest|canonical_digest)$/, (_, m) => (m[1] === "catalog" ? "Listed the Even Agents" : "Checked an agent's package")],
  [/^even_agent_tab_(list|open|close)$/, (i, m) => or(`${PAST[m[1]]} an agent's tab:`, page(i.url), m[1] === "list" ? "Listed the agents' tabs" : `${PAST[m[1]]} an agent's tab`)],
  [/^even_github_(accounts|switch_account)$/, (i, m) => (m[1] === "accounts" ? "Listed the GitHub accounts" : or("Switched GitHub to", str(i.login) || str(i.account), "Switched the GitHub account"))],
  [/^even_integrations$/, () => "Listed your connections"],
  [/^even_docker_(images|templates|volumes)$/, (_, m) => `Listed container ${m[1]}`],
  [/^even_docker_compose_(up|down)$/, (i, m) => or(`${m[1] === "up" ? "Started" : "Stopped"} the stack`, about(i), m[1] === "up" ? "Started a stack" : "Stopped a stack")],
  [/^even_docker_(status|run|pull|launch)$/, (i, m) => (m[1] === "status" ? "Checked Docker" : or(`${PAST[m[1]]} the container`, about(i), `${PAST[m[1]]} a container`))],
  [/^even_llm_(hardware|recommended|models|endpoint|chat|status)$/, (i, m) =>
    m[1] === "chat" ? or("Asked the local model", str(i.id), "Asked a local model") : m[1] === "hardware" ? "Checked what models this computer can run" : m[1] === "models" || m[1] === "recommended" ? "Listed local models" : "Checked the local model"],
  [/^even_computer_(screenshot|click|mouse|type|key|rotate|ui_tree|job|url|status|templates|wait|copy)$/, (i, m) => {
    const it = str(i.id) ? clip(str(i.id), MAX_NAME) : "the virtual computer";
    const said: Record<string, string> = {
      screenshot: `Took a picture of ${it}`,
      click: `Clicked ${or("", spot(i), "").trim() || "something"} on ${it}`,
      mouse: `Moved the mouse on ${it}`,
      type: `Typed on ${it}`,
      key: `Pressed ${str(i.key) || str(i.keys) || "a key"} on ${it}`,
      rotate: `Turned ${it}`,
      ui_tree: `Looked at the screen of ${it}`,
      job: "Checked a command on the virtual computer",
      url: `Opened ${page(i.url) || "a link"} on ${it}`,
      status: str(i.id) ? `Checked ${it}` : "Checked the virtual computers",
      templates: "Listed the kinds of virtual computer",
      wait: `Waited for ${it}`,
      copy: str(i.src) ? `Copied ${fileName(str(i.src))} ${i.to_guest === false ? "from" : "to"} ${it}` : `Copied a file on ${it}`,
    };
    return said[m[1]];
  }],
  // the assistant's own
  [/^ea_routine_(checklist|check)$/, (_, m) => (m[1] === "check" ? "Ticked a routine's checklist" : "Edited a routine's checklist")],
  [/^ea_company_match$/, (i) => or("Looked for the company behind", str(i.from) || page(i.url) || q(i.subject), "Looked for the company it belongs to")],
  [/^ea_guide(_targets)?$/, (_, m) => (m[1] ? "Listed what a guide can point at" : "Showed you around")],
  [/^ea_set_names$/, (i) => or("Saved the names:", [str(i.name), str(i.userName)].filter(Boolean).join(", "), "Saved your names")],
  [/^ea_notify$/, (i) => or("Notified you:", q(i.title || i.text), "Notified you")],
  [/^ea_attach$/, (i) => or("Attached", Array.isArray(i.files) ? i.files.map((f) => fileName(str(f))).filter(Boolean).join(", ") : "", "Attached files")],
  [/^ea_mission_log$/, (i) => or("Noted on the mission:", q(i.text), "Wrote in the mission's log")],
  [/^ea_mission_measure$/, (i) => or("Recorded", str(i.value) && `${str(i.value)} on a mission's target`, "Recorded a mission's target")],
  [/^ea_runs_search$/, (i) => or("Searched my past runs for", q(i.text) || str(i.day), "Searched my past runs")],
  [/^ea_stage_find$/, (i) => or("Looked for the saved item", q(i.query), "Looked through saved items")],
  [/^ea_mode$/, (i) => or("Switched to the", str(i.mode) && `${str(i.mode)} view`, "Switched your view")],
  [/^memory_remember$/, (i) => or("Remembered:", q(i.text), "Remembered something")],
  [/^memory_(recall|search)$/, (i) => or("Searched my memory for", q(i.query), "Checked my memory")],
  [/^memory_journal$/, (i) => (str(i.action) === "get" ? "Read my journal" : or("Wrote in my journal:", q(i.text), "Wrote in my journal"))],
  // services
  [/^connect_execute$/, (i) => or("Used", str(i.tool) && words(str(i.tool)), "Used a connected app")],
  [/^connect_search$/, (i) => or("Looked for a service:", q(i.query), "Looked for a service")],
  // the coding agent's own
  [/^Skill$/, (i) => or("Used the skill", clip(str(i.skill).replace(/^evenpkg_[0-9a-f]+_[0-9a-f]+_/, "").replace(/[_-]+/g, " "), 60), "Used a skill")],
  [/^(Task|Agent)$/, (i) => or("Handed to a helper:", q(i.description || i.prompt), "Handed work to a helper")],
  [/^SendMessage$/, (i) => or(`Messaged ${clip(str(i.to) || "an agent", MAX_NAME)}:`, q(i.summary || i.message), "Messaged an agent")],
  [/^ListAgents$/, () => "Listed the agents at work"],
  [/^TaskStop$/, () => "Stopped a background task"],
  [/^Monitor$/, (i) => or("Kept watch:", q(i.description), "Kept watch on a task")],
  [/^(Glob|Grep|LS)$/, (i) => or("Searched for", q(i.pattern) && q(i.pattern) + (str(i.path) ? ` in ${fileName(str(i.path))}` : ""), "Searched the files")],
  [/^WebSearch$/, (i) => or("Searched the web for", q(i.query || i.command), "Searched the web")],
  [/^WebFetch$/, (i) => or("Read", page(i.url), "Read a web page")],
];

/** Past work kept by termem: its tools have bare names ("search"). */
const TERMEM: Record<string, string> = { search: "Searched earlier work for", recall: "Recalled earlier work", get_session: "Read an earlier session", read_board: "Read the shared board", post: "Posted on the shared board" };

const PAST: Record<string, string> = {
  add: "Added", apply: "Applied", audit: "Checked", cancel: "Cancelled", check: "Checked", close: "Closed", complete: "Completed", connect: "Connected", copy: "Copied", cp: "Copied",
  create: "Created", delete: "Deleted", deploy: "Deployed", disable: "Turned off", disconnect: "Disconnected", download: "Downloaded", edit: "Edited", enable: "Turned on", exec: "Ran",
  execute: "Ran", export: "Exported", fetch: "Fetched", fill: "Filled in", find: "Looked for", get: "Read", inspect: "Inspected", install: "Installed", launch: "Started", list: "Listed",
  logs: "Read the log of", merge: "Merged", move: "Moved", open: "Opened", package: "Packaged", post: "Posted", pull: "Downloaded", push: "Pushed", query: "Queried", read: "Read",
  remove: "Removed", reply: "Replied to", resolve: "Resolved", restart: "Restarted", run: "Ran", save: "Saved", search: "Searched", send: "Sent", set: "Set", start: "Started",
  status: "Checked", stop: "Stopped", switch: "Switched", test: "Tested", update: "Updated", upload: "Uploaded", upsert: "Saved", validate: "Checked", wait: "Waited for", write: "Wrote",
};
const THING: Record<string, string> = { docker: "container", llm: "local model", computer: "virtual computer", mcp: "MCP server", todo: "to-do", secret: "saved key", vault: "Vault item", ea: "", even: "" };
const plural = (s: string) => (/s$/.test(s) ? s : /[^aeiou]y$/.test(s) ? `${s.slice(0, -1)}ies` : `${s}s`);

/** "stripe_list_invoices" as "stripe list invoices". */
const words = (s: string) => clip(s.replace(/([a-z])([A-Z])/g, "$1 $2").replace(/[_.-]+/g, " "), 60);

/** What the call is about, from the fields that usually say it. */
function about(i: Input): string {
  for (const k of ["title", "name", "query", "topic", "task", "description", "url", "image", "file", "path", "symbol", "template", "cmd", "command", "sql"]) {
    const v = str(i[k]);
    // Data that did not parse is not a name.
    if (!v || /^\s*[[{]/.test(v.slice(0, 50))) continue;
    if (k === "url") return page(v);
    if (k === "file" || k === "path") return fileName(v);
    return clip(firstLine(v), 90);
  }
  // A short id is a name ("postgres"); a long one says nothing.
  const id = str(i.id);
  return id && id.length <= 24 && !/\d{4,}/.test(id) ? id : "";
}

/** Reads a tool's own name: "even_docker_logs" + postgres is "Read the log of
 *  a container: postgres". */
function fromName(tool: string, server: string, i: Input): string {
  const parts = tool.replace(/([a-z])([A-Z])/g, "$1_$2").toLowerCase().split(/[_.-]+/).filter(Boolean);
  const at = parts[parts.length - 1] in PAST && !(parts[0] in PAST) ? parts.length - 1 : parts.findIndex((p) => p in PAST);
  const what = about(i);
  const from = server && !/^even/.test(server) ? ` (${server})` : "";
  const tail = what ? `: ${what}` : "";
  if (at < 0) return `Used ${words(tool)}${from}${tail}`;
  const verb = PAST[parts[at]];
  const rest = parts.filter((p, n) => n !== at && p !== "even" && p !== "ea").map((p) => THING[p] ?? p).filter(Boolean).join(" ");
  if (!rest) return what ? `${verb} ${what}${from}` : `Used ${words(tool)}${from}`;
  const many = parts[at] === "list" || parts[at] === "search";
  const thing = many ? plural(rest) : /s$/.test(rest) ? rest : `${/^[aeiou]|^MCP/.test(rest) ? "an" : "a"} ${rest}`;
  return `${verb} ${thing}${from}${tail}`;
}

/** One call in plain words, with what it worked on. */
export function stepText(t: ChatToolCall): string {
  const i = toolInput(t);
  const { tool, server } = nameOf(t.name);
  const files = filesOf(t);
  let s = "";
  if (tool === "Bash") s = str(i.description) || firstLine(i.command) || "Ran a command";
  else if (tool === "Read") s = or("Read", files.map(fileName).join(", "), "Read a file");
  else if (/^(Write|Edit|MultiEdit|NotebookEdit)$/.test(tool)) s = or(tool === "Write" ? "Wrote" : "Changed", files.map(fileName).join(", "), "Changed a file");
  else if (server === "termem" && TERMEM[tool]) s = [TERMEM[tool], q(i.query)].filter(Boolean).join(" ").replace(/ for$/, "");
  else {
    for (const [re, say] of RULES) {
      const m = re.exec(tool);
      if (m) {
        s = say(i, m);
        if (tool.startsWith("app_")) s = s.replace(/\b(on|at|into|in) the page\b/, "$1 the app");
        break;
      }
    }
  }
  return clip(s || fromName(tool, server, i), MAX_STEP);
}
