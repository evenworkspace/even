import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { forwardUp, pagerSetCapability } from "./pager";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(vi.fn()),
}));

vi.mock("@/lib/cloud", () => ({
  cloud: {
    channel: vi.fn(() => ({
      on: vi.fn().mockReturnThis(),
      subscribe: vi.fn(),
    })),
    removeChannel: vi.fn(),
  },
}));

beforeEach(() => {
  vi.clearAllMocks();
});

describe("forwardUp", () => {
  it("forwards payload to pager_remote_up with pairing id, msg_id, and ciphertext", async () => {
    const mockInvoke = vi.mocked(invoke);
    mockInvoke.mockResolvedValue(undefined);

    await forwardUp({ msg_id: "m1", ciphertext: "ct1" }, "pid-1");

    expect(mockInvoke).toHaveBeenCalledWith("pager_remote_up", {
      pairingId: "pid-1",
      msgId: "m1",
      ciphertext: "ct1",
    });
  });

  it("ignores payload missing msg_id", async () => {
    const mockInvoke = vi.mocked(invoke);

    await forwardUp({ ciphertext: "ct1" } as Record<string, string>, "pid-1");

    expect(mockInvoke).not.toHaveBeenCalled();
  });

  it("ignores payload missing ciphertext", async () => {
    const mockInvoke = vi.mocked(invoke);

    await forwardUp({ msg_id: "m1" } as Record<string, string>, "pid-1");

    expect(mockInvoke).not.toHaveBeenCalled();
  });

  it("ignores null payload", async () => {
    const mockInvoke = vi.mocked(invoke);

    await forwardUp(null, "pid-1");

    expect(mockInvoke).not.toHaveBeenCalled();
  });

  it("does not throw when invoke rejects", async () => {
    const mockInvoke = vi.mocked(invoke);
    mockInvoke.mockRejectedValue(new Error("network error"));

    await expect(
      forwardUp({ msg_id: "m1", ciphertext: "ct1" }, "pid-1"),
    ).resolves.toBeUndefined();

    expect(mockInvoke).toHaveBeenCalled();
  });
});

describe("pagerSetCapability", () => {
  it("invokes pager_set_capability with pairing id and capability", async () => {
    const mockInvoke = vi.mocked(invoke);
    mockInvoke.mockResolvedValue(undefined);

    await pagerSetCapability("pid-1", "full");

    expect(mockInvoke).toHaveBeenCalledWith("pager_set_capability", {
      pairingId: "pid-1",
      capability: "full",
    });
  });

  it("accepts approvals capability", async () => {
    const mockInvoke = vi.mocked(invoke);
    mockInvoke.mockResolvedValue(undefined);

    await pagerSetCapability("pid-2", "approvals");

    expect(mockInvoke).toHaveBeenCalledWith("pager_set_capability", {
      pairingId: "pid-2",
      capability: "approvals",
    });
  });
});
