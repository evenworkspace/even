import { describe, expect, it } from "vitest";
import { applyStreamEvent, type ChatMessage, type ChatToolCall } from "@/lib/agentChat";
import { describeWork, doingNow, failedText, peekAt, workTitle } from "@/lib/workSentence";
import { stepText } from "@/lib/toolStep";

let n = 0;
const tool = (name: string, input: unknown = {}, extra: Partial<ChatToolCall> = {}): ChatToolCall => ({ id: `t${n++}`, name, input, output: "ok", ...extra });
const read = (p: string) => tool("Read", { file_path: p });
const edit = (p: string) => tool("Edit", { file_path: p });
const bash = (command: string) => tool("Bash", { command });

describe("what the assistant did, as a sentence", () => {
  it("counts files once, and shortens the second count", () => {
    const tools = [read("/a.ts"), read("/b.ts"), read("/a.ts"), edit("/a.ts"), edit("/c.ts"), bash("cd web && npx vitest run")];
    expect(workTitle(tools)).toBe("Read 2 files, changed 2 and ran the tests");
    expect(describeWork(tools).parts.map((p) => p.tools)).toEqual([[0, 1, 2], [3, 4], [5]]);
  });

  it("names a single file", () => {
    expect(workTitle([read("/src/StartMenu.tsx"), edit("/src/StartMenu.tsx")])).toBe("Read StartMenu.tsx and changed StartMenu.tsx");
    expect(workTitle([read("/a"), read("/b"), edit("C:\\x\\c.ts")])).toBe("Read 2 files and changed c.ts");
  });

  it("only says 'changed 3' right after a count of files", () => {
    expect(workTitle([read("/a"), read("/b"), bash("ls"), edit("/a"), edit("/b")])).toBe("Read 2 files, ran a command and changed 2 files");
    expect(workTitle([tool("WebFetch"), tool("WebFetch"), edit("/a"), edit("/b")])).toBe("Read 2 web pages and changed 2 files");
  });

  it("knows a test run from a command that only mentions one", () => {
    for (const c of ["cargo test --lib", "cd x; npm test", "CI=1 pnpm run test", "python3 -m pytest -q", "npx playwright test", "(cargo test 2>&1 | tail)"])
      expect(workTitle([bash(c)]), c).toBe("Ran the tests");
    for (const c of ['grep -rn "cargo test" docs', "cat jest.config.js", "echo npm test", "npm install"])
      expect(workTitle([bash(c)]), c).toBe("Ran a command");
  });

  it("reads Codex and OpenCode calls, whose input is a plain command or a list of changes", () => {
    expect(workTitle([tool("Bash", "go test ./..."), tool("Edit", [{ path: "/a.go" }, { path: "/b.go" }])])).toBe("Ran the tests and changed 2 files");
    expect(workTitle([tool("Bash", "ls"), tool("Edit", null)])).toBe("Ran a command and changed a file");
  });

  it("speaks for itself, and says the rest is more", () => {
    expect(workTitle([tool("mcp__even-memory__memory_journal")])).toBe("Updated my journal");
    const many = ["Bash", "Read", "Edit", "WebSearch", "Task", "mcp__even__browser_click"].map((x) => tool(x));
    expect(workTitle(many)).toBe("Ran a command, read a file, changed a file, searched the web and did 2 more things");
    expect(describeWork(many).parts[4].tools).toEqual([4, 5]);
    // One left over is named, not counted.
    expect(workTitle(many.slice(0, 5))).toMatch(/ and delegated a task$/);
  });

  it("tells what runs now apart from what is done", () => {
    const tools = [read("/a"), tool("Bash", { command: "npm test" }, { output: undefined, startedMs: 5 })];
    const live = describeWork(tools, true);
    expect(live.parts.map((p) => p.text)).toEqual(["read a"]);
    expect(live.now).toEqual({ text: "Running the tests", tool: 1, startedMs: 5 });
    expect(live.tookMs).toBeNull();
    // A stopped turn: nothing runs any more.
    expect(describeWork(tools, false).now).toBeNull();
    expect(describeWork(tools, false).parts.map((p) => p.text)).toEqual(["read a", "ran the tests"]);
    expect(doingNow(tool("mcp__even__browser_click"))).toBe("Using the browser");
    expect(doingNow(tool("mcp__x__odd"))).toBe("Using a tool");
  });

  it("says how long it took only when it knows", () => {
    const a = tool("Bash", {}, { startedMs: 1000, endedMs: 3000 });
    const b = tool("Read", {}, { startedMs: 4000, endedMs: 73_000 });
    expect(describeWork([a, b]).tookMs).toBe(72_000);
    expect(describeWork([a, tool("Read")]).tookMs).toBeNull();
  });

  it("says what did not work", () => {
    expect(describeWork([tool("Bash", {}, { failed: true }), tool("Read")]).failed).toEqual([0]);
    expect(failedText(0, 3)).toBe("");
    expect(failedText(1, 1)).toBe("It didn't work");
    expect(failedText(1, 4)).toBe("One step didn't work");
    expect(failedText(2, 4)).toBe("2 steps didn't work");
    expect(failedText(2, 2)).toBe("None of it worked");
  });

  it("a step says what it worked on", () => {
    expect(stepText(read("/src/a.ts"))).toBe("Read a.ts");
    expect(stepText(tool("Bash", { command: "ls -la", description: "List files" }))).toBe("List files");
    expect(stepText(tool("Bash", "ls -la"))).toBe("ls -la");
    expect(stepText(tool("Grep", { pattern: "foo" }))).toBe("Searched for “foo”");
    expect(stepText(tool("mcp__acme__frobnicate"))).toBe("Used frobnicate (acme)");
    expect(stepText(tool("Bash", "x".repeat(400))).length).toBeLessThanOrEqual(160);
  });
});

describe("a step's times and failure come with its events", () => {
  it("keeps when it began, when it ended, and that it failed", () => {
    let m: ChatMessage = { id: "a", role: "assistant", parts: [] };
    const ev = (e: object) => (m = applyStreamEvent(m, { request_id: "r", ...e } as Parameters<typeof applyStreamEvent>[1]).message);
    ev({ kind: "tool", toolId: "1", name: "Bash", at: 1000 });
    // The same call again, with its input: the start stays.
    ev({ kind: "tool", toolId: "1", name: "Bash", toolInput: '{"command":"false"}', at: 1200 });
    ev({ kind: "tool_result", toolId: "1", toolOutput: "Exit code 1", toolFailed: true, at: 4000 });
    const p = m.parts[0];
    expect(p.type === "tool" && p.tool).toMatchObject({ startedMs: 1000, endedMs: 4000, failed: true, output: "Exit code 1" });
  });
});

describe("the small card over a word", () => {
  it("a single command shows the end of what came back, as it reads on a terminal", () => {
    const t = tool("Bash", { command: "npm test", description: "Run the tests" }, { output: "a\nb\n\u001b[32mc\u001b[0m\n\n10%\r100%\nd\r\ne\n", startedMs: 1, endedMs: 33_001 });
    expect(peekAt([t], [0], "Ran the tests")).toEqual({
      title: "Run the tests",
      lines: ["c", "100%", "d", "e"].map((text) => ({ text, state: null })),
      more: 0,
      tookMs: 33_000,
    });
  });

  it("a running or silent command shows the command, a file its path, data nothing", () => {
    const run = tool("Bash", { command: "sleep 5", description: "Wait" }, { output: undefined });
    expect(peekAt([run], [0], "", true)!.lines).toEqual([{ text: "sleep 5", state: null }]);
    expect(peekAt([read("/src/a.ts")], [0], "")!.lines).toEqual([{ text: "/src/a.ts", state: null }]);
    expect(peekAt([tool("mcp__x__y", {}, { output: '{"a":1}' })], [0], "")!.lines).toEqual([]);
  });

  it("several steps show the last five, and how many came before", () => {
    const tools = Array.from({ length: 7 }, (_, i) => read(`/f${i}.ts`));
    tools[6].failed = true;
    const p = peekAt(tools, [0, 1, 2, 3, 4, 5, 6], "Read 7 files")!;
    expect(p.title).toBe("Read 7 files");
    expect(p.more).toBe(2);
    expect(p.lines.map((l) => l.text)).toEqual(["Read f2.ts", "Read f3.ts", "Read f4.ts", "Read f5.ts", "Read f6.ts"]);
    expect(p.lines[4].state).toBe("failed");
    expect(peekAt(tools, [], "x")).toBeNull();
    const same = [read("/a"), read("/b"), read("/b"), read("/b")];
    expect(peekAt(same, [0, 1, 2, 3], "")!.lines).toEqual([{ text: "Read a", state: "done" }, { text: "Read b", state: "done", times: 3 }]);
  });
});
