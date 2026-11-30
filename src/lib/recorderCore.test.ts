import { describe, expect, it } from "vitest";
import {
  buildTimeline,
  escapeHtml,
  formatDuration,
  jsonForInlineScript,
  inferCols,
  parseRecording,
  redactSecrets,
  terminalDelta,
  termTextUntil,
} from "./recorderCore";

describe("redactSecrets", () => {
  it("redacts OpenAI/Anthropic style keys", () => {
    const s = redactSecrets("export KEY=sk-ant-api03-abcdefghij0123456789 done");
    expect(s).toBe("export KEY=[REDACTED:api-key] done");
  });

  it("redacts GitHub tokens (classic and fine-grained)", () => {
    expect(redactSecrets("token ghp_abcdefghijklmnopqrst1234")).toBe(
      "token [REDACTED:github-token]"
    );
    expect(redactSecrets("pat github_pat_11ABCDEFG_abcdefghijklmnop")).toBe(
      "pat [REDACTED:github-token]"
    );
    expect(redactSecrets("gho_abcdefghijklmnopqrstu")).toBe("[REDACTED:github-token]");
  });

  it("redacts AWS access key ids", () => {
    expect(redactSecrets("aws AKIAIOSFODNN7EXAMPLE end")).toBe("aws [REDACTED:aws-key] end");
  });

  it("redacts Slack tokens", () => {
    expect(redactSecrets("xoxb-123456789012-abcdef")).toBe("[REDACTED:slack-token]");
    expect(redactSecrets("xoxp-1111-2222-3333-abcd")).toBe("[REDACTED:slack-token]");
    expect(redactSecrets("xoxa-2-511111111-31111111111-abcd")).toBe("[REDACTED:slack-token]");
  });

  it("redacts PEM private key blocks including the body", () => {
    const pem =
      "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA7bq\nsecretlines\n-----END RSA PRIVATE KEY-----";
    expect(redactSecrets(`before\n${pem}\nafter`)).toBe(
      "before\n[REDACTED:private-key]\nafter"
    );
  });

  it("redacts an unterminated private key block to the end of the chunk", () => {
    const s = redactSecrets("x\n-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg");
    expect(s).toBe("x\n[REDACTED:private-key]");
  });

  it("redacts JWTs", () => {
    const jwt =
      "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N";
    expect(redactSecrets(`Authorization: Bearer ${jwt}`)).toBe(
      "Authorization: Bearer [REDACTED:jwt]"
    );
  });

  it("leaves ordinary output alone", () => {
    const s = "npm install done in 3s, wrote src/lib/skill.ts (sk-etch is not a key)";
    expect(redactSecrets(s)).toBe(s);
  });

  it("is idempotent", () => {
    const once = redactSecrets("key sk-abcdefghijklmnop1234");
    expect(redactSecrets(once)).toBe(once);
  });
});

describe("terminalDelta", () => {
  it("returns everything on the first snapshot", () => {
    expect(terminalDelta("", "hello")).toBe("hello");
  });

  it("returns empty when nothing changed", () => {
    expect(terminalDelta("abc", "abc")).toBe("");
  });

  it("returns the appended tail on plain growth", () => {
    expect(terminalDelta("abc", "abcdef")).toBe("def");
  });

  it("re-anchors after the ring buffer drops its front", () => {
    // Unique numbered lines, like real output. The ring dropped the first
    // lines and appended NEW after the retained tail.
    const lines = Array.from({ length: 60 }, (_, i) => `line-${i} output text`).join("\n");
    const prev = lines;
    const cur = lines.slice(400) + "NEW";
    expect(terminalDelta(prev, cur)).toBe("NEW");
  });

  it("falls back to the whole snapshot when no overlap remains", () => {
    const prev = "a".repeat(400);
    const cur = "z".repeat(400);
    expect(terminalDelta(prev, cur)).toBe(cur);
  });
});

describe("parseRecording + timeline", () => {
  const jsonl = [
    JSON.stringify({ kind: "start", ts: 1000, agent: "claude", task: "fix bug", base: "abc" }),
    JSON.stringify({ kind: "term", ts: 2000, data: "hello " }),
    "not json at all",
    "",
    JSON.stringify({ kind: "term", ts: 3000, data: "world" }),
    JSON.stringify({
      kind: "end",
      ts: 4000,
      status: "ended",
      reason: "stopped",
      diff: { files: 2, insertions: 10, deletions: 3 },
    }),
  ].join("\n");

  it("parses tolerantly and sorts by ts", () => {
    const evs = parseRecording(jsonl);
    expect(evs.map((e) => e.kind)).toEqual(["start", "term", "term", "end"]);
  });

  it("re-redacts terminal chunks on parse", () => {
    const line = JSON.stringify({ kind: "term", ts: 1, data: "k sk-abcdefghijklmnop1234" });
    expect(parseRecording(line)[0].data).toBe("k [REDACTED:api-key]");
  });

  it("builds a timeline with duration, marks and chunks", () => {
    const tl = buildTimeline(parseRecording(jsonl));
    expect(tl.start).toBe(1000);
    expect(tl.end).toBe(4000);
    expect(tl.duration).toBe(3000);
    expect(tl.chunks.length).toBe(2);
    expect(tl.marks.map((m) => m.kind)).toEqual(["start", "end"]);
    expect(tl.startEvent?.task).toBe("fix bug");
    expect(tl.endEvent?.diff?.files).toBe(2);
  });

  it("scrubs terminal text by replay-clock time", () => {
    const tl = buildTimeline(parseRecording(jsonl));
    // gaps here are all under IDLE_CAP_MS, so vt == wall offset
    expect(termTextUntil(tl, 500)).toBe("");
    expect(termTextUntil(tl, 1000)).toBe("hello ");
    expect(termTextUntil(tl, 9999)).toBe("hello world");
  });

  it("handles an empty recording", () => {
    const tl = buildTimeline(parseRecording(""));
    expect(tl.chunks).toEqual([]);
    expect(tl.duration).toBe(1);
  });

  it("compresses idle gaps into the replay clock, keeping wall time", () => {
    const evs = parseRecording(
      [
        JSON.stringify({ kind: "start", ts: 0 }),
        JSON.stringify({ kind: "term", ts: 1000, data: "a" }),
        JSON.stringify({ kind: "term", ts: 3_601_000, data: "b" }), // 1h idle
        JSON.stringify({ kind: "end", ts: 3_602_000 }),
      ].join("\n")
    );
    const tl = buildTimeline(evs);
    expect(tl.wallDuration).toBe(3_602_000);
    // 1000 + capped hour (IDLE_CAP_MS) + 1000
    expect(tl.duration).toBe(4000);
    expect(tl.chunks[1].vt).toBe(3000);
    expect(tl.marks[1].vt).toBe(4000);
    // scrubbing just past the capped pause reaches the post-idle output
    expect(termTextUntil(tl, 3000)).toBe("ab");
  });
});

describe("export helpers", () => {
  it("formats durations", () => {
    expect(formatDuration(5_000)).toBe("5s");
    expect(formatDuration(72_000)).toBe("1m 12s");
    expect(formatDuration(3_900_000)).toBe("1h 05m");
  });

  it("makes JSON safe for an inline script tag", () => {
    const s = jsonForInlineScript({ a: "</script><script>alert(1)</script>" });
    expect(s).not.toContain("</script>");
    expect(JSON.parse(s.replace(/<\\\//g, "</"))).toEqual({
      a: "</script><script>alert(1)</script>",
    });
  });

  it("escapes html text", () => {
    expect(escapeHtml('<b a="c">&')).toBe("&lt;b a=&quot;c&quot;&gt;&amp;");
  });
});

describe("tool call events", () => {
  const line = (o: object) => JSON.stringify(o);

  it("keeps tool calls as timeline marks, not terminal chunks", () => {
    const rec = [
      line({ kind: "start", ts: 1000, agent: "claude" }),
      line({ kind: "tool", ts: 2000, name: "Bash", summary: "git status", risky: false }),
      line({ kind: "term", ts: 3000, data: "on branch main" }),
      line({ kind: "end", ts: 4000, status: "done" }),
    ].join("\n");
    const tl = buildTimeline(parseRecording(rec));
    const tool = tl.marks.find((m) => m.kind === "tool");
    expect(tool).toBeDefined();
    expect(tool?.name).toBe("Bash");
    expect(tool?.summary).toBe("git status");
    // it must not be replayed as terminal text
    expect(tl.chunks.some((c) => c.data.includes("git status"))).toBe(false);
  });

  it("redacts secrets inside a recorded tool summary", () => {
    const rec = line({
      kind: "tool",
      ts: 1000,
      name: "Bash",
      summary: "curl -H 'authorization: Bearer sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'",
    });
    const [ev] = parseRecording(rec);
    expect(ev.summary).not.toContain("sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    expect(ev.summary).toContain("REDACTED");
  });

  it("preserves the risky flag so the rail can mark approval-path calls", () => {
    const rec = [
      line({ kind: "tool", ts: 1000, name: "Bash", summary: "git push", risky: true }),
      line({ kind: "tool", ts: 2000, name: "Read", summary: "", risky: false }),
    ].join("\n");
    const marks = buildTimeline(parseRecording(rec)).marks.filter((m) => m.kind === "tool");
    expect(marks.map((m) => m.risky)).toEqual([true, false]);
  });
});

describe("navigation events", () => {
  const line = (o: object) => JSON.stringify(o);

  it("keeps navigations as marks with their url", () => {
    const rec = [
      line({ kind: "start", ts: 1000, agent: "claude" }),
      line({ kind: "nav", ts: 2000, tab: "tab-1", url: "https://even.dev/docs" }),
      line({ kind: "nav", ts: 2500, tab: "tab-1", url: "https://even.dev/docs/agents" }),
      line({ kind: "term", ts: 3000, data: "done" }),
    ].join("\n");
    const tl = buildTimeline(parseRecording(rec));
    const navs = tl.marks.filter((m) => m.kind === "nav");
    expect(navs).toHaveLength(2);
    expect(navs[0].url).toBe("https://even.dev/docs");
    expect(navs[1].tab).toBe("tab-1");
    // successive navigations keep their order, so the path reads correctly
    expect(navs.map((n) => n.ts)).toEqual([2000, 2500]);
  });
});

describe("terminal geometry", () => {
  const line = (o: object) => JSON.stringify(o);

  it("uses recorded resizes as the geometry track", () => {
    const rec = [
      line({ kind: "start", ts: 1000, agent: "opencode" }),
      line({ kind: "resize", ts: 1100, cols: 234, rows: 40 }),
      line({ kind: "term", ts: 1200, data: "wide output" }),
      line({ kind: "resize", ts: 2000, cols: 66, rows: 20 }),
      line({ kind: "term", ts: 2100, data: "narrow output" }),
    ].join("\n");
    const tl = buildTimeline(parseRecording(rec));
    expect(tl.geometryInferred).toBe(false);
    expect(tl.geometry.map((g) => g.cols)).toEqual([234, 66]);
    // the narrow one comes later in replay time, so a seek can pick it up
    expect(tl.geometry[1].vt).toBeGreaterThan(tl.geometry[0].vt);
  });

  it("infers width from a TUI box border when nothing was recorded", () => {
    const border = "\u256d" + "\u2500".repeat(78) + "\u256e";
    const rec = [
      line({ kind: "start", ts: 1000, agent: "opencode" }),
      line({ kind: "term", ts: 1100, data: border + "\r\nshort\r\n" }),
    ].join("\n");
    const tl = buildTimeline(parseRecording(rec));
    expect(tl.geometryInferred).toBe(true);
    expect(tl.geometry[0].cols).toBe(80);
  });

  it("ignores ANSI escapes when measuring width", () => {
    // Same 80-wide border wrapped in colour codes: a naive length would be far wider.
    const ESC = String.fromCharCode(27);
    const border =
      ESC + "[38;5;240m\u256d" + "\u2500".repeat(78) + "\u256e" + ESC + "[0m";
    expect(inferCols([{ data: border }])).toBe(80);
  });

  it("ignores implausible line widths instead of sizing the terminal to them", () => {
    // A 5000-char line is wrapped output, not a 5000-column terminal.
    expect(inferCols([{ data: "x".repeat(5000) }])).toBe(100);
    // Too narrow to be a terminal width either.
    expect(inferCols([{ data: "hi" }])).toBe(100);
    expect(inferCols([])).toBe(100);
  });

  it("falls back to the 90th percentile for line-oriented output", () => {
    // No box drawing (Claude Code style): one runaway line must not define it.
    const lines = Array.from({ length: 20 }, () => "a".repeat(70));
    lines.push("b".repeat(399));
    expect(inferCols([{ data: lines.join("\n") }])).toBe(70);
  });
});
