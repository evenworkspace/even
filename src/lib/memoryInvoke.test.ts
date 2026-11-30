import { beforeEach, describe, expect, it, vi } from "vitest";

// These tests pin the ARGUMENT NAMES the memory client sends to Tauri.
// Nothing else catches a mismatch: TypeScript cannot see the Rust signature,
// and a wrong name fails at runtime inside a catch, so the UI just quietly
// stops working. That is exactly how `setSetting` shipped sending `valueJson`
// to a command whose parameter is `value`, silently discarding every capture
// setting the user changed.
//
// When you add a memory command, add its call here with the names from the
// Rust `#[tauri::command]` signature (camelCased by Tauri).

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

const {
  setSetting,
  getSettings,
  queryFacts,
  deleteFact,
  updateFact,
  decideStaged,
  stagedList,
} = await import("./memory");

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue({});
});

describe("memory command arguments", () => {
  it("memory_settings_set takes key + value, never valueJson", async () => {
    await setSetting("sources", { terminal: true });
    const [cmd, args] = invoke.mock.calls[0];
    expect(cmd).toBe("memory_settings_set");
    expect(args).toEqual({ key: "sources", value: { terminal: true } });
    expect(args).not.toHaveProperty("valueJson");
  });

  it("sends the value as JSON, not a stringified blob", async () => {
    await setSetting("browser", { mode: "allowlist", allowlist: ["example.com"] });
    const [, args] = invoke.mock.calls[0] as [string, Record<string, unknown>];
    expect(typeof args.value).toBe("object");
  });

  it("memory_query takes mode + paramsJson (a string)", async () => {
    invoke.mockResolvedValue({ facts: [] });
    await queryFacts({ search: "redis" });
    const [cmd, args] = invoke.mock.calls[0] as [string, Record<string, unknown>];
    expect(cmd).toBe("memory_query");
    expect(args.mode).toBe("facts");
    expect(typeof args.paramsJson).toBe("string");
    expect(JSON.parse(args.paramsJson as string).entity).toBe("redis");
  });

  it("fact mutations pass the id and the documented fields", async () => {
    await updateFact("f1", { statement: "new" });
    expect(invoke.mock.calls[0][0]).toBe("memory_fact_update");
    expect(invoke.mock.calls[0][1]).toMatchObject({ id: "f1", statement: "new" });

    invoke.mockReset();
    invoke.mockResolvedValue({});
    await deleteFact("f2");
    expect(invoke.mock.calls[0]).toEqual(["memory_fact_delete", { id: "f2" }]);

    invoke.mockReset();
    invoke.mockResolvedValue({});
    await decideStaged("f3", true);
    expect(invoke.mock.calls[0]).toEqual(["memory_staged_decide", { id: "f3", accept: true }]);
  });

  it("read commands take no surprise arguments", async () => {
    await getSettings();
    expect(invoke.mock.calls[0]).toEqual(["memory_settings_get"]);

    invoke.mockReset();
    invoke.mockResolvedValue({ staged: [] });
    await stagedList(10);
    expect(invoke.mock.calls[0]).toEqual(["memory_staged_list", { limit: 10 }]);
  });

  it("a failed save reports false so the UI can revert and warn", async () => {
    invoke.mockRejectedValue(new Error("invalid args"));
    expect(await setSetting("sources", { terminal: true })).toBe(false);
  });
});
