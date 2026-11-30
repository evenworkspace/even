import { beforeEach, describe, expect, it, vi } from "vitest";

// The sync client's mappers, and the argument names it sends to Tauri.
//
// Every field here crosses a language boundary that TypeScript cannot check:
// the backend serialises snake_case Rust structs, the client reads camelCase.
// A renamed field fails silently inside a `catch` and the settings pane just
// shows zeros, which is exactly how this feature would look if it were broken.

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

const {
  EMPTY_SYNC_STATUS,
  parseMemorySettings,
  parseSyncStatus,
  summarizeSync,
  syncForget,
  syncKeyReady,
  syncPull,
  syncPush,
  syncStatus,
  toPullReport,
  toPushReport,
} = await import("./memory");

const ENDPOINT = {
  url: "https://project.supabase.co",
  api_key: "sb_publishable_x",
  access_token: "jwt",
  user_id: "user-1",
};

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue({});
});

describe("parseSyncStatus", () => {
  it("reads a full status from the backend's snake_case", () => {
    const status = parseSyncStatus({
      device_id: "8f14e45f-ceea-467a-9c1e-1f2b3c4d5e6f",
      enabled: true,
      policy_allows: true,
      endpoint_ready: true,
      watermark: 1_700_000_000_000,
      cursors: { "other-device/graph": 4, "other-device/episodes": 2 },
      interval_secs: 900,
      last_push: { at: 10, ok: true, scheduled: true, blobs: 2, facts: 30, episodes: 5, more: false },
      last_pull: { at: 20, ok: false, scheduled: false, error: "memory sync unreachable" },
    });
    expect(status.deviceId).toBe("8f14e45f-ceea-467a-9c1e-1f2b3c4d5e6f");
    expect(status.enabled).toBe(true);
    expect(status.endpointReady).toBe(true);
    expect(status.intervalSecs).toBe(900);
    expect(status.lastPush).toMatchObject({ ok: true, scheduled: true, blobs: 2, facts: 30 });
    expect(status.lastPush?.error).toBeNull();
    expect(status.lastPull).toMatchObject({ ok: false, scheduled: false, error: "memory sync unreachable" });
  });

  it("splits cursors on the LAST slash, so a device id survives intact", () => {
    const { cursors } = parseSyncStatus({ cursors: { "8f14e45f-ceea-467a/graph": 7 } });
    expect(cursors).toEqual([{ device: "8f14e45f-ceea-467a", stream: "graph", seq: 7 }]);
  });

  it("drops a cursor key with no stream rather than inventing one", () => {
    expect(parseSyncStatus({ cursors: { graph: 1, "/graph": 2 } }).cursors).toEqual([]);
  });

  it("a machine that has never synced reports no identity, not an empty one", () => {
    expect(parseSyncStatus({ device_id: null }).deviceId).toBeNull();
    expect(parseSyncStatus({ device_id: "" }).deviceId).toBeNull();
    expect(parseSyncStatus({}).lastPush).toBeNull();
  });

  it("fails closed on junk: off, nothing synced, but not blocked by a policy it cannot see", () => {
    const status = parseSyncStatus({ enabled: "yes", endpoint_ready: 1, watermark: "soon", interval_secs: 0 });
    expect(status.enabled).toBe(false);
    expect(status.endpointReady).toBe(false);
    expect(status.watermark).toBe(0);
    expect(status.intervalSecs).toBe(EMPTY_SYNC_STATUS.intervalSecs);
    expect(status.policyAllows).toBe(true);
  });

  it("only an explicit false is a managed ban", () => {
    expect(parseSyncStatus({ policy_allows: false }).policyAllows).toBe(false);
    expect(parseSyncStatus({}).policyAllows).toBe(true);
  });
});

describe("report mappers", () => {
  it("maps a push report field for field", () => {
    expect(
      toPushReport({
        device_id: "d1",
        blobs: 3,
        facts: 40,
        fact_sources: 40,
        entities: 12,
        edges: 7,
        episodes: 9,
        bytes: 4096,
        unreadable_skipped: 1,
        oversize_skipped: 2,
        more: true,
      }),
    ).toEqual({
      deviceId: "d1",
      blobs: 3,
      facts: 40,
      episodes: 9,
      entities: 12,
      edges: 7,
      bytes: 4096,
      unreadableSkipped: 1,
      oversizeSkipped: 2,
      more: true,
    });
  });

  it("maps a pull report, keeping stalls and gaps visible", () => {
    const report = toPullReport({
      device_id: "d1",
      blobs_applied: 2,
      facts_inserted: 11,
      facts_invalidated: 3,
      entities_inserted: 4,
      edges_inserted: 5,
      episodes_inserted: 6,
      stalled: ["other/graph: wrong key", 7],
      gaps: ["other/episodes: seq 4 missing"],
      more: false,
    });
    expect(report).toMatchObject({ blobs: 2, facts: 11, factsInvalidated: 3, episodes: 6 });
    expect(report.stalled).toEqual(["other/graph: wrong key"]);
    expect(report.gaps).toEqual(["other/episodes: seq 4 missing"]);
  });

  it("an empty report is zeros, never NaN", () => {
    expect(toPushReport({})).toMatchObject({ blobs: 0, facts: 0, bytes: 0, more: false });
    expect(toPullReport({})).toMatchObject({ blobs: 0, facts: 0, stalled: [], gaps: [] });
  });
});

describe("sync command arguments", () => {
  it("push and pull take the endpoint under the name the Rust command uses", async () => {
    await syncPush(ENDPOINT);
    expect(invoke.mock.calls[0]).toEqual(["memory_sync_push", { endpoint: ENDPOINT }]);

    invoke.mockReset();
    invoke.mockResolvedValue({});
    await syncPull(ENDPOINT);
    expect(invoke.mock.calls[0]).toEqual(["memory_sync_pull", { endpoint: ENDPOINT }]);

    invoke.mockReset();
    invoke.mockResolvedValue({});
    await syncForget(ENDPOINT);
    expect(invoke.mock.calls[0]).toEqual(["memory_sync_forget", { endpoint: ENDPOINT }]);
  });

  it("status takes no arguments", async () => {
    await syncStatus();
    expect(invoke.mock.calls[0]).toEqual(["memory_sync_status"]);
  });

  it("the DEK probe passes userId, the name cloud_sync_key_load expects", async () => {
    invoke.mockResolvedValue("ZGVr");
    expect(await syncKeyReady("user-1")).toBe(true);
    expect(invoke.mock.calls[0]).toEqual(["cloud_sync_key_load", { userId: "user-1" }]);

    invoke.mockReset();
    invoke.mockResolvedValue(null);
    expect(await syncKeyReady("user-1")).toBe(false);
  });
});

describe("degrading safely", () => {
  it("a rejected call reports the reason instead of throwing into the pane", async () => {
    invoke.mockRejectedValue("sync is locked on this device: enter the sync passphrase first");
    const res = await syncPush(ENDPOINT);
    expect(res.ok).toBe(false);
    if (!res.ok) expect(res.error).toContain("locked on this device");
  });

  it("an Error object keeps its message", async () => {
    invoke.mockRejectedValue(new Error("memory sync unreachable"));
    const res = await syncPull(ENDPOINT);
    expect(res).toEqual({ ok: false, error: "memory sync unreachable" });
  });

  it("a blank failure still says something", async () => {
    invoke.mockRejectedValue("   ");
    const res = await syncPull(ENDPOINT);
    expect(res.ok).toBe(false);
    if (!res.ok) expect(res.error.length).toBeGreaterThan(0);
  });

  it("an unavailable status command reads as off, not as an exception", async () => {
    invoke.mockRejectedValue(new Error("command not found"));
    expect(await syncStatus()).toEqual(EMPTY_SYNC_STATUS);
  });

  it("a forget that could not reach the server is not reported as done", async () => {
    invoke.mockResolvedValue({
      blobs_deleted: 0,
      cloud_cleared: false,
      local_cleared: true,
      error: "memory sync unreachable",
    });
    const res = await syncForget(ENDPOINT);
    expect(res.ok).toBe(true);
    if (res.ok) {
      expect(res.report.cloudCleared).toBe(false);
      expect(res.report.error).toBe("memory sync unreachable");
    }
  });
});

describe("summarizeSync", () => {
  const push = (over: Partial<ReturnType<typeof toPushReport>> = {}) =>
    ({ ok: true as const, report: { ...toPushReport({}), ...over } });
  const pull = (over: Partial<ReturnType<typeof toPullReport>> = {}) =>
    ({ ok: true as const, report: { ...toPullReport({}), ...over } });

  it("reports both directions with their counts", () => {
    const { ok, text } = summarizeSync(
      push({ blobs: 2, facts: 40, episodes: 5 }),
      pull({ blobs: 1, facts: 3, episodes: 1 }),
    );
    expect(ok).toBe(true);
    expect(text).toContain("Published 40 facts and 5 episodes.");
    expect(text).toContain("Merged 3 facts and 1 episode from your other devices.");
  });

  it("says nothing happened rather than showing a row of zeros", () => {
    const { text } = summarizeSync(push(), pull());
    expect(text).toBe("Nothing new to publish. Nothing new from your other devices.");
  });

  it("singularises one of a thing", () => {
    const { text } = summarizeSync(push({ blobs: 1, facts: 1, episodes: 1 }), pull());
    expect(text).toContain("Published 1 fact and 1 episode.");
  });

  it("keeps the half that worked when the other fails", () => {
    const { ok, text } = summarizeSync(
      { ok: false, error: "sync is locked on this device" },
      pull({ blobs: 1, facts: 9, episodes: 0 }),
    );
    expect(ok).toBe(false);
    expect(text).toContain("Could not publish: sync is locked on this device");
    expect(text).toContain("Merged 9 facts");
  });

  it("names a retraction that arrived from another device", () => {
    expect(summarizeSync(push(), pull({ blobs: 1, factsInvalidated: 2 })).text).toContain(
      "2 facts were marked wrong elsewhere.",
    );
    expect(summarizeSync(push(), pull({ blobs: 1, factsInvalidated: 1 })).text).toContain(
      "1 fact was marked wrong elsewhere.",
    );
  });

  it("does not call a run with a stalled stream a success", () => {
    const { ok, text } = summarizeSync(push(), pull({ blobs: 1, stalled: ["other/graph: wrong key"] }));
    expect(ok).toBe(false);
    expect(text).toContain("other/graph: wrong key");
  });

  it("tells the user there is more waiting", () => {
    expect(summarizeSync(push({ blobs: 1, more: true }), pull()).text).toContain(
      "There is more waiting",
    );
  });

  it("surfaces rows that stayed behind", () => {
    const { text } = summarizeSync(push({ blobs: 1, unreadableSkipped: 1, oversizeSkipped: 2 }), pull());
    expect(text).toContain("1 row could not be decrypted");
    expect(text).toContain("2 rows were too large to send.");
  });

  it("both halves down reads as a plain failure", () => {
    const { ok, text } = summarizeSync(
      { ok: false, error: "memory sync unreachable" },
      { ok: false, error: "memory sync unreachable" },
    );
    expect(ok).toBe(false);
    expect(text).toContain("Could not publish");
    expect(text).toContain("Could not read your other devices");
  });
});

describe("the sync.enabled setting", () => {
  it("defaults to off", () => {
    expect(parseMemorySettings({}).syncEnabled).toBe(false);
  });

  it("is on only for a real boolean true", () => {
    expect(parseMemorySettings({ "sync.enabled": true }).syncEnabled).toBe(true);
    expect(parseMemorySettings({ "sync.enabled": "true" }).syncEnabled).toBe(false);
    expect(parseMemorySettings({ "sync.enabled": 1 }).syncEnabled).toBe(false);
    expect(parseMemorySettings({ "sync.enabled": false }).syncEnabled).toBe(false);
  });

  it("does not disturb the other settings", () => {
    const parsed = parseMemorySettings({ "sync.enabled": true, terminal_access: true });
    expect(parsed.terminalAccess).toBe(true);
    expect(parsed.encryptAtRest).toBe(false);
  });
});
