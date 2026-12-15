import { describe, expect, it } from "vitest";
import {
  assistantBlocks,
  composerNote,
  groupRoutines,
  hiddenTool,
  isRoutineMarker,
  routineRunView,
  liveActivity,
  systemLine,
  toolWords,
} from "@/lib/assistantDisplay";
import type { ChatMessage, ChatToolCall, RoutineRunRef } from "@/lib/agentChat";

const tool = (name: string, extra: Partial<ChatToolCall> = {}): ChatToolCall =>
  ({ id: `${name}-${Math.random()}`, name, input: {}, output: "ok", ...extra }) as ChatToolCall;
const reply = (parts: ChatMessage["parts"]): ChatMessage => ({ id: "a", role: "assistant", parts });

describe("the Assistant's layout, shared by the desktop and the phone", () => {
  it("names tools in plain words, MCP prefixes and all", () => {
    expect(toolWords("Bash")).toBe("Ran a command");
    expect(toolWords("mcp__even__ea_routine_add")).toBe("Scheduled a routine");
    expect(toolWords("mcp__even-memory__memory_recall")).toBe("Checked memory");
    expect(toolWords("SomethingNew")).toBe("Used a tool");
    expect(hiddenTool("mcp__x__ToolSearch")).toBe(true);
    expect(hiddenTool("TodoWrite")).toBe(true);
    expect(hiddenTool("Bash")).toBe(false);
  });

  it("collapses consecutive tool calls into one line, skipping plumbing", () => {
    const m = reply([
      { type: "text", text: "Looking." },
      { type: "tool", tool: tool("Bash") },
      { type: "tool", tool: tool("ToolSearch") },
      { type: "tool", tool: tool("Bash") },
      { type: "tool", tool: tool("Read") },
      { type: "text", text: "Done." },
      { type: "tool", tool: tool("WebSearch") },
    ]);
    const blocks = assistantBlocks(m);
    expect(blocks.map((b) => b.kind)).toEqual(["text", "tools", "text", "tools"]);
    const first = blocks[1];
    expect(first.kind === "tools" && first.tools.length).toBe(3);
  });

  it("says Thinking… before anything shows, Working… after a finished tool run", () => {
    expect(liveActivity(reply([]))).toBe("Thinking…");
    expect(liveActivity(reply([{ type: "tool", tool: tool("Bash") }]))).toBe("Working…");
    expect(liveActivity(reply([{ type: "tool", tool: tool("Bash", { output: undefined }) }]))).toBe("");
    expect(liveActivity(reply([{ type: "text", text: "Hi" }]))).toBe("");
  });

  it("turns routine runs and agent updates into system lines", () => {
    const u = (text: string): ChatMessage => ({ id: "u", role: "user", parts: [{ type: "text", text }] });
    expect(systemLine(u("[Routine: Morning brief] Summarise my inbox"))).toEqual({ kind: "routine", text: "Routine: Morning brief" });
    expect(systemLine(u("[Agent update: Fix login] finished (run r-42)"))).toEqual({
      kind: "agent",
      text: "Agent update: Fix login",
      run: "r-42",
    });
    expect(systemLine(u("hello"))).toBeNull();
    expect(systemLine(reply([{ type: "text", text: "[Routine: x]" }]))).toBeNull();
  });

  describe("routine runs", () => {
    const u = (id: string, text: string, ts?: number): ChatMessage => ({ id, role: "user", parts: [{ type: "text", text }], ts });
    const a = (id: string, parts: ChatMessage["parts"], extra: Partial<ChatMessage> = {}): ChatMessage => ({
      id,
      role: "assistant",
      parts,
      ...extra,
    });
    const t = (text: string) => ({ type: "text" as const, text });

    it("folds a routine trigger with every reply up to the next user-side message", () => {
      const items = groupRoutines([
        u("1", "hi"),
        a("2", [t("hello")]),
        u("3", "[Routine: Morning brief] Summarise my inbox", 1700000000000),
        a("4", [{ type: "tool", tool: tool("mcp__even__gmail_list_messages") }, t("Looking")]),
        a("5", [t("## Inbox\n**3 emails**, none urgent.")]),
        u("6", "[Routine: Standup] Post standup"),
        a("7", [t("Posted.")]),
        u("8", "[Agent update: Fix login] done"),
        a("9", [t("The login fix landed.")]),
        u("10", "thanks"),
      ]);
      expect(items.map((it) => (it.kind === "routine" ? `R:${it.run.id}` : it.m.id))).toEqual(["1", "2", "R:3", "R:6", "8", "9", "10"]);
      const brief = items[2].kind === "routine" ? items[2].run : null;
      expect(brief?.name).toBe("Morning brief");
      expect(brief?.ts).toBe(1700000000000);
      expect(brief?.replies.map((m) => m.id)).toEqual(["4", "5"]);
      expect(brief?.summary).toBe("Inbox");
      expect(brief?.running).toBe(false);
      expect(brief?.needsYou).toBe(false);
    });

    it("leaves a thread without routines exactly as it was", () => {
      const msgs = [u("1", "hi"), a("2", [t("hello")])];
      expect(groupRoutines(msgs)).toEqual(msgs.map((m) => ({ kind: "message", m })));
    });

    it("marks the run that holds the streaming reply as running", () => {
      const items = groupRoutines([u("1", "[Routine: Brief] go"), a("2", [], { pending: true })], true);
      expect(items[0].kind === "routine" && items[0].run.running).toBe(true);
      expect(items[0].kind === "routine" && items[0].run.summary).toBe("");
      const done = groupRoutines([u("1", "[Routine: Brief] go"), a("2", [t("ok")]), u("3", "hi"), a("4", [])], true);
      expect(done[0].kind === "routine" && done[0].run.running).toBe(false);
    });

    it("summarises the final text: first line, plain, clipped to 80", () => {
      const long = "x".repeat(120);
      const [it1] = groupRoutines([u("1", "[Routine: R] go"), a("2", [t("- " + long)])]);
      const s = it1.kind === "routine" ? it1.run.summary : "";
      expect(s.length).toBe(80);
      expect(s.endsWith("…")).toBe(true);
      const [it2] = groupRoutines([u("1", "[Routine: R] go"), a("2", [], { error: true, errorText: "timed out" })]);
      expect(it2.kind === "routine" && it2.run.summary).toBe("Failed: timed out");
    });

    it("flags a run that needs the user: ea_notify, or a closing question", () => {
      const run = (m: ChatMessage) => {
        const [it] = groupRoutines([u("1", "[Routine: R] go"), m]);
        return it.kind === "routine" ? it.run.needsYou : null;
      };
      expect(run(a("2", [{ type: "tool", tool: tool("mcp__even__ea_notify") }, t("Told you.")]))).toBe(true);
      expect(run(a("2", [t("Two invoices are due. Pay them now?")]))).toBe(true);
      expect(run(a("2", [t("All quiet.")]))).toBe(false);
    });
  });

  describe("background routine runs: attributed by run, never by position", () => {
    const u = (id: string, text: string): ChatMessage => ({ id, role: "user", parts: [{ type: "text", text }] });
    const a = (id: string, text: string, extra: Partial<ChatMessage> = {}): ChatMessage => ({
      id,
      role: "assistant",
      parts: text ? [{ type: "text", text }] : [],
      ...extra,
    });
    const marker = (id: string, ref: Partial<RoutineRunRef> = {}): ChatMessage => ({
      id,
      role: "user",
      ts: 1_000,
      parts: [{ type: "text", text: "[Routine: Night analytics] Pull the numbers" }],
      routineRun: {
        runId: `run_${id}`,
        routineId: "r_1",
        name: "Night analytics",
        thread: `ea--rt_${id}`,
        state: "running",
        prompt: "[Routine: Night analytics] Pull the numbers",
        startedMs: 2_000,
        ...ref,
      },
    });
    const ids = (items: ReturnType<typeof groupRoutines>) => items.map((it) => (it.kind === "routine" ? `R:${it.run.id}` : it.m.id));

    it("the assistant's own replies after a routine fires stay normal messages", () => {
      // The assistant was busy with a background build; a routine fired; the
      // assistant then reported on the build and answered the user, all while the
      // routine was still working in its own thread.
      const main = [
        u("1", "run the nightly build in the background"),
        a("2", "Started the build."),
        marker("m"),
        a("3", "", { notice: { kind: "task", status: "finished", description: "build", summary: "" } }),
        a("4", "The build passed."),
        u("5", "great, what's next?"),
        a("6", "Next is the release notes.", { pending: true }),
      ];
      const routineThread = [u("p", "[Routine: Night analytics] Pull the numbers"), a("r1", "Signups up 4%.")];
      const live = (key: string) => (key === "ea--rt_m" ? { messages: routineThread, streaming: true } : undefined);
      const items = groupRoutines(main, true, live);
      expect(ids(items)).toEqual(["1", "2", "R:m", "3", "4", "5", "6"]);
      const run = items[2].kind === "routine" ? items[2].run : null;
      expect(run?.replies.map((m) => m.id)).toEqual(["r1"]);
      expect(run?.running).toBe(true);
      expect(run?.streaming).toBe(true);
      expect(run?.ts).toBe(2_000);
      expect(run?.summary).toBe("");
    });

    it("a finished run shows the transcript its marker kept, with its summary and needs-you flag", () => {
      const done = marker("m", {
        state: "done",
        summary: "Signups up 4%.",
        needsYou: true,
        replies: [a("r1", "Signups up 4%. Post the chart?")],
      });
      const [it] = groupRoutines([done, a("x", "unrelated")]);
      expect(it.kind === "routine" && it.run.replies.map((m) => m.id)).toEqual(["r1"]);
      expect(it.kind === "routine" && it.run.summary).toBe("Signups up 4%.");
      expect(it.kind === "routine" && it.run.needsYou).toBe(true);
      expect(it.kind === "routine" && it.run.running).toBe(false);
    });

    it("a queued run says so and neither summarises nor flags", () => {
      const m = marker("q", { state: "queued", startedMs: undefined });
      expect(isRoutineMarker(m)).toBe(true);
      const v = routineRunView(m as ChatMessage & { routineRun: RoutineRunRef });
      expect(v).toMatchObject({ queued: true, running: false, summary: "", needsYou: false, ts: 1_000 });
    });

    it("legacy turns without a run id still fold by position, and a background marker ends that fold", () => {
      const items = groupRoutines([
        u("1", "[Routine: Morning brief] Summarise my inbox"),
        a("2", "Three emails."),
        marker("m"),
        a("3", "Unrelated reply after the marker."),
      ]);
      expect(ids(items)).toEqual(["R:1", "R:m", "3"]);
      const legacy = items[0].kind === "routine" ? items[0].run : null;
      expect(legacy?.replies.map((m) => m.id)).toEqual(["2"]);
      expect(legacy?.ref).toBeUndefined();
    });

    it("a run whose live thread is not loaded yet shows no replies rather than borrowing any", () => {
      const items = groupRoutines([marker("m"), a("3", "main reply")], false, () => undefined);
      expect(ids(items)).toEqual(["R:m", "3"]);
      expect(items[0].kind === "routine" && items[0].run.replies).toEqual([]);
    });
  });

  it("words the composer note like the desktop", () => {
    expect(composerNote("Nova", "she", 0)).toBe("Nova asks before she sends, pays or deletes anything for you.");
    expect(composerNote("Nova", null, 0)).toBe("Nova asks before sending, paying or deleting anything for you.");
    expect(composerNote("Nova", "she", 1)).toBe("Nova will get your next message when she finishes this one.");
    expect(composerNote("Nova", null, 2)).toBe("Nova will get your 2 messages after this one.");
  });
});

describe("the overnight memory tidy line", () => {
  it("stands on its own instead of folding into the routine before it", () => {
    const m = (id: string, role: ChatMessage["role"], text: string, extra: Partial<ChatMessage> = {}): ChatMessage => ({
      id,
      role,
      parts: [{ type: "text", text }],
      ...extra,
    });
    const items = groupRoutines([
      m("1", "user", "[Routine: Morning brief] Write my brief"),
      m("2", "assistant", "Two meetings today."),
      m("3", "assistant", "Overnight I tidied my memory.", {
        notice: { kind: "memory", status: "finished", description: "Memory tidy", summary: "" },
      }),
      m("4", "assistant", "Late reply to the routine."),
    ]);
    expect(items.map((i) => i.kind)).toEqual(["routine", "message", "message"]);
    expect(items[0].kind === "routine" && items[0].run.replies.map((r) => r.id)).toEqual(["2"]);
  });

  it("names the tidy tool in plain words", () => {
    expect(toolWords("mcp__even-memory__memory_tidy")).toBe("Tidied its memory");
  });
});
