import { describe, expect, it } from "vitest";
import {
  DEFAULT_RETENTION_DAYS,
  addDomain,
  normalizeDomain,
  parseMemorySettings,
  removeDomain,
  toggleSource,
} from "./memory";

const ALL_OFF = { terminal: false, agent: false, todo: false, browser: false, folder: false };

describe("normalizeDomain", () => {
  it("reduces a URL to a bare lowercase host", () => {
    expect(normalizeDomain("https://www.Example.com/x")).toBe("example.com");
    expect(normalizeDomain("https://docs.example.co.uk/x")).toBe("docs.example.co.uk");
    expect(normalizeDomain("https://example.com:8080/a?b=1")).toBe("example.com");
  });

  it("accepts bare hosts and strips a leading www", () => {
    expect(normalizeDomain("  Example.com/path ")).toBe("example.com");
    expect(normalizeDomain("www.example.com")).toBe("example.com");
    expect(normalizeDomain("example.com.")).toBe("example.com");
    expect(normalizeDomain("sub.www.example.com")).toBe("sub.www.example.com");
  });

  it("rejects junk", () => {
    expect(normalizeDomain("not a domain!")).toBeNull();
    expect(normalizeDomain("")).toBeNull();
    expect(normalizeDomain("   ")).toBeNull();
    expect(normalizeDomain("localhost")).toBeNull();
    expect(normalizeDomain("example")).toBeNull();
    expect(normalizeDomain("chrome://settings")).toBeNull();
    expect(normalizeDomain("ftp://example.com")).toBeNull();
    expect(normalizeDomain("https://exa mple.com")).toBeNull();
    expect(normalizeDomain("-bad.example.com")).toBeNull();
  });
});

describe("addDomain", () => {
  it("normalizes and appends", () => {
    expect(addDomain([], "https://www.example.com/x")).toEqual(["example.com"]);
    expect(addDomain(["example.com"], "docs.example.com")).toEqual(["example.com", "docs.example.com"]);
  });

  it("dedupes case-insensitively", () => {
    const list = ["example.com"];
    expect(addDomain(list, "EXAMPLE.com")).toBe(list);
    expect(addDomain(list, "https://www.example.com/")).toBe(list);
  });

  it("ignores invalid input without mutating the list", () => {
    const list = ["example.com"];
    expect(addDomain(list, "not a domain!")).toBe(list);
    expect(list).toEqual(["example.com"]);
  });
});

describe("removeDomain", () => {
  it("removes a host case-insensitively", () => {
    expect(removeDomain(["example.com", "docs.example.com"], "EXAMPLE.com")).toEqual(["docs.example.com"]);
  });

  it("leaves the list alone when the host is absent", () => {
    expect(removeDomain(["example.com"], "other.com")).toEqual(["example.com"]);
  });
});

describe("toggleSource", () => {
  const base = { terminal: true, agent: false, todo: true, browser: false, folder: false };

  it("turns one source on without dropping the others", () => {
    expect(toggleSource(base, "agent", true)).toEqual({
      terminal: true,
      agent: true,
      todo: true,
      browser: false,
      folder: false,
    });
  });

  it("turns one source off without dropping the others", () => {
    expect(toggleSource(base, "terminal", false)).toEqual({
      terminal: false,
      agent: false,
      todo: true,
      browser: false,
      folder: false,
    });
  });

  it("returns the same object when the value would not change", () => {
    expect(toggleSource(base, "terminal", true)).toBe(base);
  });

  it("never mutates the input", () => {
    const copy = { ...base };
    toggleSource(base, "browser", true);
    expect(base).toEqual(copy);
  });
});

describe("parseMemorySettings", () => {
  it("defaults to all-off, empty allowlist, 90 days, pipeline off", () => {
    const s = parseMemorySettings({});
    expect(s.sources).toEqual(ALL_OFF);
    expect(s.browser).toEqual({ mode: "allowlist", allowlist: [], blocklist: [] });
    expect(s.retentionDays).toBe(DEFAULT_RETENTION_DAYS);
    expect(s.pipelineEnabled).toBe(false);
  });

  it("reads the sources and browser objects, ignoring junk", () => {
    const s = parseMemorySettings({
      sources: { terminal: true, browser: true, junk: 1 },
      browser: { mode: "all_except", allowlist: ["a.com"], blocklist: ["b.com"], extra: true },
    });
    expect(s.sources.terminal).toBe(true);
    expect(s.sources.browser).toBe(true);
    expect(s.sources.agent).toBe(false);
    expect(s.browser).toEqual({ mode: "all_except", allowlist: ["a.com"], blocklist: ["b.com"] });
  });

  it("reads retention_days and the pipeline flag from either shape", () => {
    expect(parseMemorySettings({ retention_days: 30 }).retentionDays).toBe(30);
    expect(parseMemorySettings({ "pipeline.enabled": true }).pipelineEnabled).toBe(true);
    expect(parseMemorySettings({ pipeline: { enabled: true } }).pipelineEnabled).toBe(true);
  });

  it("fails closed on junk values", () => {
    const s = parseMemorySettings({
      retention_days: "soon",
      sources: "junk",
      browser: null,
      "pipeline.enabled": 1,
    });
    expect(s.retentionDays).toBe(DEFAULT_RETENTION_DAYS);
    expect(s.sources.terminal).toBe(false);
    expect(s.browser.mode).toBe("allowlist");
    expect(s.pipelineEnabled).toBe(false);
  });

  it("tier-2 executor is off unless configured, and junk reads as off", () => {
    expect(parseMemorySettings({}).tier2).toEqual({ mode: null, agent: null, model: null });
    expect(parseMemorySettings({ "tier2.mode": 1, "tier2.agent": "", "tier2.model": "  " }).tier2.mode).toBeNull();
    const s = parseMemorySettings({ "tier2.mode": "agent", "tier2.agent": "claude", "tier2.model": "haiku" });
    expect(s.tier2).toEqual({ mode: "agent", agent: "claude", model: "haiku" });
  });
});

describe("terminal access", () => {
  it("is off unless the user turned it on", () => {
    expect(parseMemorySettings({}).terminalAccess).toBe(false);
    expect(parseMemorySettings({ terminal_access: false }).terminalAccess).toBe(false);
    expect(parseMemorySettings({ terminal_access: true }).terminalAccess).toBe(true);
  });

  it("ignores a non-boolean value rather than opening access", () => {
    expect(parseMemorySettings({ terminal_access: "yes" }).terminalAccess).toBe(false);
    expect(parseMemorySettings({ terminal_access: 1 }).terminalAccess).toBe(false);
  });
});

describe("encrypt at rest", () => {
  it("is off unless the user turned it on", () => {
    expect(parseMemorySettings({}).encryptAtRest).toBe(false);
    expect(parseMemorySettings({ encrypt_at_rest: true }).encryptAtRest).toBe(true);
    // The backend has stored it as a JSON string in the past; read both.
    expect(parseMemorySettings({ encrypt_at_rest: "true" }).encryptAtRest).toBe(true);
  });

  it("does not treat a stray value as consent to encrypt", () => {
    expect(parseMemorySettings({ encrypt_at_rest: 1 }).encryptAtRest).toBe(false);
    expect(parseMemorySettings({ encrypt_at_rest: "yes" }).encryptAtRest).toBe(false);
  });
});
