import { describe as group, expect, it } from "vitest";
import { CODING_AGENTS } from "@/lib/codingAgents";
import { commandFor, describe, optionsOf, parseKept, readArgs, readCommand, withOption, type Setup } from "@/lib/starts";

const setup = (agent: string, values: Setup["values"] = {}, extra = ""): Setup => ({ agent, values, extra });

group("starting an agent in a terminal", () => {
  it("makes the command the options say", () => {
    expect(commandFor(setup("claude"))).toBe("claude");
    expect(commandFor(setup("claude", { skip: true, effort: "high" }))).toBe("claude --dangerously-skip-permissions --effort high");
    expect(commandFor(setup("claude", { continue: true }, " --chrome "))).toBe("claude --continue --chrome");
    expect(commandFor(setup("codex", { search: true, continue: true }))).toBe("codex resume --last --search");
  });

  it("puts only a name into the command, never a second one", () => {
    expect(commandFor(setup("claude", { model: "opus; rm -rf ~" }))).toBe("claude");
    expect(commandFor(setup("claude", { model: "--version" }))).toBe("claude");
    expect(commandFor(setup("claude", { effort: true }))).toBe("claude");
    expect(commandFor(setup("claude"), { how: "session", session: "a' b" })).toBe("claude --resume 'a'\\'' b'");
  });

  it("opens the same chat again on a restart", () => {
    const s = setup("claude", { skip: true, continue: true });
    expect(commandFor(s, { how: "session", session: "abc-1" })).toBe("claude --resume abc-1 --dangerously-skip-permissions");
    expect(commandFor(s, { how: "pick" })).toBe("claude --resume --dangerously-skip-permissions");
    expect(commandFor(s, { how: "new" })).toBe("claude --dangerously-skip-permissions");
    expect(commandFor(setup("codex", { search: true }), { how: "session", session: "id1" })).toBe("codex resume id1 --search");
    expect(commandFor(setup("grok"), { how: "session", session: "id1" })).toBe("grok --continue");
  });

  it("reads back what a running agent was started with, and no prompt", () => {
    expect(readArgs("claude", ["claude", "--effort=high", "--dangerously-skip-permissions", "fix the form"])).toEqual({ skip: true, effort: "high" });
    expect(readArgs("codex", ["codex", "-c", "model_reasoning_effort=low", "--search"])).toEqual({ effort: "low", search: true });
    expect(readArgs("gemini", ["gemini", "--approval-mode=plan"])).toEqual({ plan: true });
    expect(readArgs("claude", ["claude", "--continue"])).toEqual({});
  });

  it("keeps the flags it has no option for, and never a prompt", () => {
    const back = (agent: string, ...argv: string[]) => {
      const { values, extra, left } = readCommand(agent, argv);
      return { values, extra, left };
    };
    expect(back("claude", "node", "/x/claude/cli.js", "--chrome", "--mcp-config", "/a/b.json", "--resume", "0aec-1", "--effort", "low")).toEqual({
      values: { effort: "low" },
      extra: "--chrome --mcp-config /a/b.json",
      left: [],
    });
    expect(back("claude", "claude", "fix the form")).toEqual({ values: {}, extra: "", left: [] });
    expect(back("claude", "claude", "--append-system-prompt", "be kind")).toEqual({ values: {}, extra: "", left: ["--append-system-prompt"] });
    expect(back("codex", "codex", "resume", "0199-a", "--search", "-c", "a=b")).toEqual({ values: { search: true }, extra: "-c a=b", left: [] });
    expect(back("codex", "codex", "resume", "--last")).toEqual({ values: {}, extra: "", left: [] });
  });

  it("reads back every option it can write", () => {
    for (const a of CODING_AGENTS)
      for (const o of optionsOf(a.id).filter((o) => !o.start)) {
        const v = o.pick?.[0] ?? (o.models ? "some/model-1" : true);
        expect(readArgs(a.id, commandFor(setup(a.id, { [o.id]: v })).split(" ")), `${a.id} ${o.id}`).toEqual({ [o.id]: v });
      }
  });

  it("every agent that starts in a terminal has options and a way back to its chat", () => {
    for (const a of CODING_AGENTS.filter((a) => a.capabilities.launch)) {
      expect(a.options?.length, a.id).toBeGreaterThan(1);
      expect(a.resume?.latest, a.id).toBeTruthy();
    }
  });

  it("never plans and skips questions at once", () => {
    expect(withOption("claude", { plan: true }, "skip", true)).toEqual({ skip: true });
    expect(withOption("claude", { skip: true, effort: "low" }, "plan", true)).toEqual({ plan: true, effort: "low" });
    expect(withOption("claude", { skip: true }, "skip", false)).toEqual({});
  });

  it("says it in words", () => {
    expect(describe(setup("claude", { skip: true, effort: "high" }))).toBe("Doesn't ask, effort high");
    expect(describe(setup("claude"))).toBe("Asks first");
  });

  it("survives a damaged store", () => {
    expect(parseKept("nope")).toEqual({ saved: [], last: {} });
    expect(parseKept('{"saved":[{"id":"1","name":"x","agent":"gone"},{"id":"2","name":"y","agent":"claude"}],"last":[]}')).toEqual({
      saved: [{ id: "2", name: "y", agent: "claude", values: {}, extra: "" }],
      last: {},
    });
  });
});
