import { describe, expect, it } from "vitest";
import { humanSize, messageFiles, parseSentFiles } from "./sentFiles";
import type { ChatMessage } from "./agentChat";

const ID = "0123456789abcdef0123456789abcdef";
const ID2 = "fedcba9876543210fedcba9876543210";
const marker = (files: object[]) => `Attached.\neven-attachments: ${JSON.stringify(files)}`;

describe("sent files", () => {
  it("parses the marker line a tool output carries", () => {
    const got = parseSentFiles(marker([{ id: ID, name: "cut.mp4", mime: "video/mp4", kind: "video", size: 42 }]));
    expect(got).toEqual([{ id: ID, name: "cut.mp4", mime: "video/mp4", kind: "video", size: 42 }]);
  });

  it("drops bad ids and fills defaults", () => {
    expect(parseSentFiles(marker([{ id: "../etc" }, { id: ID, kind: "weird" }]))).toEqual([
      { id: ID, name: "file", mime: "application/octet-stream", kind: "file", size: 0 },
    ]);
    expect(parseSentFiles("no marker")).toEqual([]);
    expect(parseSentFiles("even-attachments: not json")).toEqual([]);
    expect(parseSentFiles(undefined)).toEqual([]);
  });

  it("collects files from ea_attach and ea_notify calls, once each", () => {
    const m: Pick<ChatMessage, "parts"> = {
      parts: [
        { type: "text", text: "Here you go." },
        { type: "tool", tool: { id: "1", name: "mcp__even__ea_attach", output: marker([{ id: ID, name: "a.pdf" }]) } },
        { type: "tool", tool: { id: "2", name: "mcp__even__ea_notify", output: marker([{ id: ID }, { id: ID2, name: "b.png", kind: "image" }]) } },
        { type: "tool", tool: { id: "3", name: "mcp__even__browser_click", output: marker([{ id: "a".repeat(32) }]) } },
        { type: "tool", tool: { id: "4", name: "mcp__even__ea_attach" } },
      ],
    };
    expect(messageFiles(m).map((f) => f.id)).toEqual([ID, ID2]);
  });

  it("formats sizes", () => {
    expect(humanSize(512)).toBe("512 B");
    expect(humanSize(2048)).toBe("2 KB");
    expect(humanSize(5 * 1024 * 1024)).toBe("5.0 MB");
  });
});
