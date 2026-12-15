import { beforeEach, describe, expect, it, vi } from "vitest";

let fire: ((payload: { enabled: boolean }) => void) | null = null;
const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((_name: string, cb: (ev: { payload: { enabled: boolean } }) => void) => {
    fire = (payload) => cb({ payload });
    return Promise.resolve(() => {});
  }),
}));

import { __resetBypassForTests, getBypass, setBypass, subscribeBypass } from "./bypass";

describe("bypass mode store", () => {
  beforeEach(() => {
    __resetBypassForTests();
    invokeMock.mockReset();
    fire = null;
  });

  it("loads the backend state and follows live events from other windows", async () => {
    invokeMock.mockResolvedValueOnce({ enabled: true, locked: false });
    const seen: boolean[] = [];
    const off = subscribeBypass(() => seen.push(getBypass().enabled));
    await vi.waitFor(() => expect(getBypass().enabled).toBe(true));
    expect(invokeMock).toHaveBeenCalledWith("bypass_mode_get");
    fire?.({ enabled: false });
    expect(getBypass().enabled).toBe(false);
    expect(seen).toEqual([true, false]);
    off();
  });

  it("setBypass calls the command and adopts its answer", async () => {
    invokeMock.mockResolvedValueOnce({ enabled: true, locked: false });
    const s = await setBypass(true);
    expect(invokeMock).toHaveBeenCalledWith("bypass_mode_set", { enabled: true });
    expect(s.enabled).toBe(true);
    expect(getBypass().enabled).toBe(true);
  });

  it("surfaces a policy refusal and leaves the state off", async () => {
    invokeMock.mockRejectedValueOnce("Bypass mode is turned off by your organization's policy.");
    await expect(setBypass(true)).rejects.toMatch(/policy/);
    expect(getBypass().enabled).toBe(false);
  });
});
