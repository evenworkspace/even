import { describe, expect, it } from "vitest";
import { compactForStorage, PERSIST_MAX_CHARS, PERSIST_MAX_MESSAGES, PERSIST_TOOL_CHARS, type ChatMessage } from "./agentChat";

const text = (id: string, t: string): ChatMessage => ({ id, role: "user", parts: [{ type: "text", text: t }] });

describe("compactForStorage", () => {
  it("clips large tool payloads and keeps small ones and text untouched", () => {
    const big = "x".repeat(PERSIST_TOOL_CHARS * 5);
    const msg: ChatMessage = {
      id: "a",
      role: "assistant",
      parts: [
        { type: "text", text: big },
        { type: "tool", tool: { id: "t1", name: "Read", input: { path: "/a" }, output: big } },
        { type: "tool", tool: { id: "t2", name: "Grep", input: { q: big }, output: "ok" } },
      ],
    };
    const [out] = compactForStorage([msg]);
    expect(out.parts[0]).toEqual({ type: "text", text: big });
    const t1 = out.parts[1].type === "tool" ? out.parts[1].tool : null;
    expect(t1?.input).toEqual({ path: "/a" });
    expect(String(t1?.output).length).toBeLessThan(PERSIST_TOOL_CHARS + 100);
    expect(String(t1?.output)).toContain(`clipped from ${(PERSIST_TOOL_CHARS * 5).toLocaleString("en-US")} characters`);
    const t2 = out.parts[2].type === "tool" ? out.parts[2].tool : null;
    expect(typeof t2?.input).toBe("string");
    expect(t2?.output).toBe("ok");
    // The live message is not mutated.
    expect(msg.parts[1].type === "tool" && msg.parts[1].tool.output).toBe(big);
  });

  it("drops pending messages and keeps only the newest threads' messages", () => {
    const many = Array.from({ length: PERSIST_MAX_MESSAGES + 30 }, (_, i) => text(`m${i}`, `${i}`));
    const out = compactForStorage([...many, { id: "p", role: "assistant", parts: [], pending: true }]);
    expect(out).toHaveLength(PERSIST_MAX_MESSAGES);
    expect(out[0].id).toBe("m30");
    expect(out[out.length - 1].id).toBe(`m${PERSIST_MAX_MESSAGES + 29}`);
  });

  it("keeps the newest messages within the character budget", () => {
    const long = "y".repeat(PERSIST_MAX_CHARS / 4);
    const msgs = Array.from({ length: 10 }, (_, i) => text(`m${i}`, long));
    const out = compactForStorage(msgs);
    expect(JSON.stringify(out).length).toBeLessThanOrEqual(PERSIST_MAX_CHARS + 10);
    expect(out[out.length - 1].id).toBe("m9");
    expect(out.length).toBeLessThan(10);
    // A single message over budget is still kept, so a thread never empties.
    expect(compactForStorage([text("solo", "z".repeat(PERSIST_MAX_CHARS * 2))])).toHaveLength(1);
  });
});

describe("attachments in a user message", () => {
  it("round-trip through the text the thread stores", async () => {
    const { splitAttachments, withAttachments } = await import("./agentChat");
    const text = withAttachments("see these", ["/a/b.png", "/c d/e.pdf"]);
    expect(text).toBe("see these\n\n[Attached files]\n- /a/b.png\n- /c d/e.pdf");
    expect(splitAttachments(text)).toEqual({ text: "see these", paths: ["/a/b.png", "/c d/e.pdf"] });
    expect(withAttachments("plain", [])).toBe("plain");
    expect(splitAttachments("plain")).toEqual({ text: "plain", paths: [] });
    // Files alone, no text.
    expect(splitAttachments(withAttachments("", ["/x.txt"]))).toEqual({ text: "", paths: ["/x.txt"] });
  });
});
