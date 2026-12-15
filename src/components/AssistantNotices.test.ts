import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => Promise.resolve(null)) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import { toNotice } from "./AssistantNotices";

describe("assistant notices", () => {
  it("reads the ea-notify payload, files included, never trusting shapes", () => {
    const id = "0123456789abcdef0123456789abcdef";
    const n = toNotice(1, {
      title: "Brief",
      text: "Your video is ready",
      urgency: "high",
      files: [{ id, name: "cut.mp4", mime: "video/mp4", kind: "video", size: 5, path: "/x/cut.mp4" }, { id: "bad" }],
    });
    expect(n?.title).toBe("Brief");
    expect(n?.files).toEqual([{ id, name: "cut.mp4", mime: "video/mp4", kind: "video", size: 5 }]);
    expect(toNotice(2, { text: "" })).toBeNull();
    expect(toNotice(3, null)).toBeNull();
    expect(toNotice(4, { text: "hi" })?.title).toBe("Your assistant");
  });
});
