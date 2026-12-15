import { describe, expect, it } from "vitest";
import { ago, formatAuditEntry, secretName, type AuditEntry } from "./audit";

const base = {
  seq: 1,
  ts_unix_ms: 1000,
  prev_hash: "sha256:p",
  entry_hash: "sha256:e",
  component: "broker",
  actor: "even",
};

describe("secretName", () => {
  it("extracts the name from an even-secret ref", () => {
    expect(secretName("even-secret://local-keychain/stripe")).toBe("stripe");
    expect(secretName("even-secret://local-keychain/github/pat#v2")).toBe("github/pat");
  });
  it("passes bare names through", () => {
    expect(secretName("MY_TOKEN")).toBe("MY_TOKEN");
  });
});

describe("ago", () => {
  it("buckets seconds/minutes/hours/days", () => {
    const now = 100_000_000;
    expect(ago(now - 30_000, now)).toBe("now");
    expect(ago(now - 5 * 60_000, now)).toBe("5m");
    expect(ago(now - 3 * 3_600_000, now)).toBe("3h");
    expect(ago(now - 49 * 3_600_000, now)).toBe("2d");
  });
});

describe("formatAuditEntry", () => {
  it("never shows an empty line", () => {
    const text = (kind: object, decision = "allowed") => formatAuditEntry({ ...base, decision, kind } as unknown as AuditEntry).text;
    expect(text({ kind: "vault_op", action: "fill", item: "Work card (Visa 4242)", site: "https://shop.example", amount: "6.96 USD" })).toBe(
      "Vault: Work card (Visa 4242) filled, 6.96 USD on shop.example",
    );
    expect(text({ kind: "remote_approval", gate_id: "g", tool: "Bash", device_label: "iPhone" }, "denied")).toContain("Bash denied from iPhone");
    expect(text({ kind: "remote_kill", targets: ["run-1"], device_label: "iPhone" })).toBe("run-1 stopped from iPhone");
    expect(text({ kind: "remote_chat", target: "ea", device_label: "iPhone", chars: 9 })).toBe("Message to ea from iPhone");
    expect(text({ kind: "memory_read", mode: "recall", rows: 14 })).toBe("Memory read (recall), 14 found");
    expect(text({ kind: "agent_run", action: "secret_used", run_id: "chat:ea", folder: "api.x.com", status: "X_KEY" })).toBe("Key X_KEY used with api.x.com by ea");
    expect(text({ kind: "something_new" })).toBe("something new");
  });

  it("formats a saved key without ever including a value", () => {
    const row = formatAuditEntry({
      ...base,
      decision: "allowed",
      kind: { kind: "secret_op", action: "store", secret_ref: "even-secret://local-keychain/stripe" },
    } as AuditEntry);
    expect(row.text).toBe("Key saved for stripe");
    expect(row.icon).toBe("key");
    expect(row.denied).toBe(false);
  });

  it("formats a key release with its consumer", () => {
    const row = formatAuditEntry({
      ...base,
      decision: "allowed",
      kind: {
        kind: "secret_op",
        action: "materialize",
        secret_ref: "even-secret://local-keychain/stripe",
        consumer: "stripe-mcp",
      },
    } as AuditEntry);
    expect(row.text).toBe("Key used for stripe by stripe-mcp");
  });

  it("formats package installs", () => {
    const row = formatAuditEntry({
      ...base,
      package_id: "acme/x",
      package_version: "1.0.0",
      kind: { kind: "install_lifecycle", action: "install" },
    } as AuditEntry);
    expect(row.text).toBe("Package acme/x 1.0.0 installed");
    expect(row.icon).toBe("package");
  });

  it("formats agent launches with the folder basename", () => {
    const row = formatAuditEntry({
      ...base,
      kind: {
        kind: "agent_run",
        action: "launch",
        run_id: "run-3",
        agent_id: "claude",
        folder: "/Users/x/proj/even",
      },
    } as AuditEntry);
    expect(row.text).toBe("Agent claude launched in even");
    expect(row.icon).toBe("agent");
  });

  it("formats run ends with status", () => {
    const row = formatAuditEntry({
      ...base,
      kind: { kind: "agent_run", action: "run_end", run_id: "run-3", status: "ended" },
    } as AuditEntry);
    expect(row.text).toBe("Agent run run-3 ended");
  });

  it("emphasizes policy denials with the reason", () => {
    const row = formatAuditEntry({
      ...base,
      decision: "denied",
      reason_code: "risk too high",
      package_id: "acme/x",
      kind: { kind: "policy_decision", policy_area: "install", requested_action: "install_package" },
    } as AuditEntry);
    expect(row.text).toBe("Denied: acme/x (install policy): risk too high");
    expect(row.denied).toBe(true);
    expect(row.icon).toBe("deny");
  });
});
