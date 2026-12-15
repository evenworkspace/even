import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
let send: (p: unknown) => void = () => {};
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (_: string, f: (e: { payload: unknown }) => void) => {
    send = (payload) => f({ payload });
    return () => {};
  },
}));
const { connectGithub, githubStep } = await import("@/lib/githubSetup");
const idle = { busy: true, percent: null, code: "", page: "", error: "" };

describe("connecting GitHub", () => {
  beforeEach(() => invoke.mockReset());

  it("says what it is doing", () => {
    expect(githubStep({ ...idle, percent: 40 })).toBe("Downloading, 40%");
    expect(githubStep({ ...idle, code: "1A2B-C3D4" })).toBe("Type this code on the GitHub page");
  });

  it("runs once at a time and reports how it ended", async () => {
    let done: () => void = () => {};
    invoke.mockImplementationOnce(() => new Promise<void>((r) => (done = r)));
    const first = connectGithub();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    send({ step: "code", code: "1A2B-C3D4", url: "https://github.com/login/device" });
    expect(await connectGithub()).toBe(false);
    done();
    expect(await first).toBe(true);
    invoke.mockRejectedValueOnce("cancelled");
    expect(await connectGithub()).toBe(false);
  });
});
