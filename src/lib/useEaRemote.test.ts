import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => Promise.resolve(null)) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import { phoneExtras, phoneView, telegramView } from "@/lib/useEaRemote";
import type { ChatMessage, ChatToolCall } from "@/lib/agentChat";
import type { Mission, Routine } from "@/lib/ea";

const u = (id: string, text: string): ChatMessage => ({ id, role: "user", parts: [{ type: "text", text }] });
const a = (id: string, text: string): ChatMessage => ({ id, role: "assistant", parts: [{ type: "text", text }] });

describe("the assistant on the phone and Telegram", () => {
  it("phone: the whole recent thread, channel markers removed", () => {
    const v = phoneView([u("1", "hi"), a("2", "hello"), u("3", "[via phone] from my phone"), a("4", "got it")]);
    expect(v.map((m) => (m.parts[0] as { text: string }).text)).toEqual(["hi", "hello", "from my phone", "got it"]);
  });

  it("phone: files on a reply ride as attachments (metadata only)", () => {
    const id = "0123456789abcdef0123456789abcdef";
    const reply: ChatMessage = {
      id: "2",
      role: "assistant",
      parts: [
        { type: "text", text: "Here is the cut." },
        {
          type: "tool",
          tool: {
            id: "t1",
            name: "mcp__even__ea_attach",
            output: `Attached cut.mp4 to your reply.\neven-attachments: [{"id":"${id}","name":"cut.mp4","mime":"video/mp4","kind":"video","size":9}]`,
          },
        },
      ],
    };
    const [, m] = phoneView([u("1", "send me the video"), reply]);
    expect(m.attachments).toEqual([{ id, name: "cut.mp4", mime: "video/mp4", kind: "video", size: 9 }]);
    expect(phoneView([a("3", "no files")])[0].attachments).toBeUndefined();
  });

  it("telegram: only replies to the latest Telegram message, stopping at a message typed elsewhere", () => {
    const msgs = [
      u("1", "[via telegram] old"),
      a("2", "old answer"),
      u("3", "[via telegram] what's on today?"),
      a("4", "Looking"),
      u("5", "[via telegram] also check mail"), // a Telegram follow-up mid-task
      a("6", "Two meetings and three emails."),
      u("7", "a desktop message later"),
      a("8", "desktop answer"),
    ];
    expect(telegramView(msgs)?.map((m) => m.id)).toEqual(["6"]);
    expect(telegramView(msgs.slice(0, 7))?.map((m) => m.id)).toEqual(["6"]);
    expect(telegramView(msgs.slice(0, 4))?.map((m) => m.id)).toEqual(["4"]);
    expect(telegramView([u("1", "desktop only"), a("2", "x")])).toBeNull();
  });

  it("phone: tool calls carry the desktop's group summaries, plumbing is hidden", () => {
    const t = (id: string, name: string, extra: Partial<ChatToolCall> = {}) =>
      ({ type: "tool" as const, tool: { id, name, input: {}, output: "ok", ...extra } as ChatToolCall });
    const reply: ChatMessage = {
      id: "r",
      role: "assistant",
      parts: [
        { type: "text", text: "On it." },
        t("1", "Bash"),
        t("2", "ToolSearch"),
        t("3", "Read", { errorText: "no such file" }),
        { type: "text", text: "Found it." },
        t("4", "Bash", { output: undefined }),
      ],
    };
    const [m] = phoneView([reply], true);
    const tools = m.parts.filter((p) => p.type === "tool") as Extract<(typeof m.parts)[number], { type: "tool" }>[];
    expect(tools.map((p) => [p.group, p.summary, p.hidden ?? false])).toEqual([
      [1, "Ran a command and read a file", false],
      [undefined, undefined, true],
      [1, "Ran a command and read a file", false],
      [5, "Ran a command", false],
    ]);
    expect(tools[0].failed).toBe(true);
    expect(tools[0].running).toBe(false);
    expect(tools[3].running).toBe(true);
    // The running reply says so, with the desktop's spinner words.
    expect(m.live).toBe(true);
    expect(m.activity).toBe("");
    // Idle: nothing is live.
    expect(phoneView([reply], false)[0].live).toBeUndefined();
  });

  it("phone: routine runs and agent updates become system lines, notices pass through", () => {
    const notice: ChatMessage = {
      id: "n",
      role: "assistant",
      parts: [{ type: "text", text: "Background task finished: Nightly build · 1m 30s" }],
      notice: { kind: "task", status: "finished", description: "Nightly build", summary: "", durationMs: 90000 },
    };
    const v = phoneView([
      u("1", "[Routine: Morning brief] Summarise my inbox"),
      a("2", "Three emails need you."),
      u("3", "[Agent update: Fix login] done (run r-9)"),
      notice,
      u("4", "[via telegram] thanks\n\nAttached files:\n- /Users/x/Desktop/shot.png"),
    ]);
    expect(v[0].line).toEqual({ kind: "routine", text: "Routine: Morning brief" });
    expect(v[0].routine).toEqual({ name: "Morning brief", summary: "Three emails need you.", needsYou: false, running: false, replies: 1 });
    expect(v[1].inRoutine).toBe("1");
    expect(v[2].routine).toBeUndefined();
    expect(v[3].inRoutine).toBeUndefined();
    expect(v[2].line).toEqual({ kind: "agent", text: "Agent update: Fix login", run: "r-9" });
    expect(v[3].notice?.status).toBe("finished");
    expect(v[4].via).toBe("telegram");
  });

  it("phone: a background routine run carries its own replies, the main thread's stay outside it (pager parity)", () => {
    const marker: ChatMessage = {
      id: "m",
      role: "user",
      ts: 5,
      parts: [{ type: "text", text: "[Routine: Night analytics] Pull the numbers" }],
      routineRun: {
        runId: "run_1",
        routineId: "r_1",
        name: "Night analytics",
        thread: "ea--rt_1",
        state: "running",
        prompt: "[Routine: Night analytics] Pull the numbers",
        startedMs: 6,
      },
    };
    const msgs = [u("1", "build it"), a("2", "Started the build."), marker, a("3", "The build passed."), u("4", "thanks")];
    const live = (key: string) =>
      key === "ea--rt_1"
        ? { messages: [u("p", "[Routine: Night analytics] Pull the numbers"), a("r1", "Signups up 4%.")], streaming: true }
        : undefined;
    const v = phoneView(msgs, false, live);
    expect(v.map((m) => m.id)).toEqual(["1", "2", "m", "r1", "3", "4"]);
    expect(v[2].routine).toEqual({ name: "Night analytics", ts: 6, summary: "", needsYou: false, running: true, replies: 1, runId: "run_1" });
    expect(v[3].inRoutine).toBe("m");
    expect(v[3].live).toBe(true);
    // The assistant's own reply after the marker is a normal message.
    expect(v[4].inRoutine).toBeUndefined();
    expect(v[4].live).toBeUndefined();

    // Ended: the transcript the marker kept, no live thread needed.
    const ended = {
      ...marker,
      routineRun: { ...marker.routineRun!, state: "done" as const, summary: "Signups up 4%.", replies: [a("r1", "Signups up 4%.")] },
    };
    const w = phoneView([ended, a("3", "The build passed.")]);
    expect(w.map((m) => [m.id, m.inRoutine])).toEqual([["m", undefined], ["r1", "m"], ["3", undefined]]);
    expect(w[0].routine?.summary).toBe("Signups up 4%.");
    expect(w[0].routine?.running).toBe(false);
  });

  it("telegram: a routine firing mid-reply does not cut the reply off", () => {
    const marker: ChatMessage = {
      id: "m",
      role: "user",
      parts: [{ type: "text", text: "[Routine: R] go" }],
      routineRun: { runId: "", routineId: "r", name: "R", thread: "ea--rt_1", state: "running", prompt: "go" },
    };
    const v = telegramView([u("1", "[via telegram] status?"), a("2", "Checking."), marker, a("3", "All green.")]);
    expect(v?.map((m) => m.id)).toEqual(["2", "3"]);
  });

  it("phone: a routine row's summary is redacted like the reply it comes from", () => {
    const v = phoneView([u("1", "[Routine: Keys] rotate"), a("2", "New key: sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789")]);
    expect(v[0].routine?.summary).not.toContain("abcdefghijklmnop");
  });

  it("phone extras: the desktop's bottom cards, the note, and routines, redacted", () => {
    const routine = (over: Partial<Routine>): Routine => ({
      id: "r1",
      name: "Morning brief",
      task: "Summarise my inbox",
      schedule: { kind: "interval", minutes: 60 },
      enabled: true,
      company: "",
      mission: "",
      createdMs: 0,
      lastRunMs: 0,
      nextRunMs: 2000,
      runs: 0,
      lastResult: "",
      builtin: false,
      ...over,
    });
    const x = phoneExtras({
      cfg: { name: "Nova", gender: "female" } as never,
      queued: 0,
      bgTasks: [{ id: "t1", kind: "local_bash", description: "Nightly build check", started_ms: 1000 }],
      tasks: {
        running: [{ runId: "run-1", paneId: "p2", task: "Fix the login bug", createdMs: 0 }],
        finished: [1, 2, 3, 4].map((i) => ({ runId: `f${i}`, paneId: "p", task: `Task ${i}`, state: "done", startedMs: 0, finishedMs: 0 })),
      },
      routines: [
        routine({ id: "off", name: "Old", enabled: false }),
        routine({ lastResult: "Used key sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCD" }),
      ],
    });
    expect(x.bgTasks).toEqual([{ id: "t1", kind: "local_bash", description: "Nightly build check", started_ms: 1000 }]);
    expect(x.tasks.running).toEqual([{ runId: "run-1", paneId: "p2", task: "Fix the login bug" }]);
    expect(x.tasks.finished.map((f) => f.runId)).toEqual(["f1", "f2", "f3"]);
    expect(x.note).toBe("Nova asks before she sends, pays or deletes anything for you.");
    expect(x.routines.map((r) => r.id)).toEqual(["r1", "off"]);
    expect(x.routines[0].schedule).toBe("every 1 hour");
    expect(x.routines[0].lastResult).not.toContain("abcdefghijklmnop");
  });

  it("sends the missions open first, with their newest log line", () => {
    const mission = (over: Partial<Mission>): Mission => ({
      id: "m",
      title: "Launch plan",
      goal: "Plan the launch",
      company: "",
      status: "active",
      plan: [],
      team: [],
      log: [],
      cadenceMinutes: 60,
      routineId: "",
      createdMs: 0,
      updatedMs: 0,
      ...over,
    });
    const x = phoneExtras({
      cfg: null,
      queued: 0,
      bgTasks: [],
      tasks: { running: [], finished: [] },
      routines: [],
      missions: [
        mission({ id: "done", status: "done", updatedMs: 9 }),
        mission({ id: "paused", status: "paused" }),
        mission({ id: "on", log: [{ ts: 1, text: "Started" }, { ts: 5, text: "Drafted the brief" }] }),
      ],
    });
    expect(x.missions.map((m) => m.id)).toEqual(["on", "paused", "done"]);
    expect(x.missions[0].lastLog).toBe("Drafted the brief");
    expect(x.missions[0].lastLogMs).toBe(5);
    expect(x.missions[0].targets).toBeUndefined();
  });

  it("sends mission targets as short lines and routine checklists as counts", () => {
    const x = phoneExtras({
      cfg: null,
      queued: 0,
      bgTasks: [],
      tasks: { running: [], finished: [] },
      routines: [
        {
          id: "r1",
          name: "Content plan",
          task: "Plan posts",
          schedule: { kind: "daily", time: "10:00" },
          enabled: true,
          company: "",
          mission: "",
          createdMs: 0,
          lastRunMs: 0,
          nextRunMs: 0,
          runs: 0,
          lastResult: "",
          builtin: false,
          checklist: [
            { id: "c1", text: "Check analytics", done: true, note: "", doneMs: 1 },
            { id: "c2", text: "Draft posts", done: false, note: "", doneMs: 0 },
          ],
        },
      ],
      missions: [
        {
          id: "m",
          title: "Grow the list",
          goal: "More readers",
          company: "",
          status: "active",
          plan: [],
          team: [],
          log: [],
          cadenceMinutes: 60,
          routineId: "",
          createdMs: 0,
          updatedMs: 0,
          targets: [
            { id: "t1", metric: "Signups", target: 500, unit: "users", deadline: "", start: null, current: 125, updatedMs: 1, history: [] },
          ],
        },
      ],
    });
    expect(x.routines[0].checklist).toEqual({ items: 2, done: 1 });
    expect(x.missions[0].targets).toEqual(["Signups: 125 of 500 users (25%)"]);
  });
});
