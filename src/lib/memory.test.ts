import { describe, expect, it } from "vitest";
import {
  buildFactParams,
  cleanTerminalText,
  statusFrom,
  formatBytes,
  formatSourceChip,
  originHost,
  relativeTime,
  trustLabel,
} from "./memory";

const NOW = Date.UTC(2026, 7, 3, 12, 0, 0);

describe("buildFactParams", () => {
  it("omits empty filters and keeps a default limit", () => {
    expect(buildFactParams({})).toEqual({ limit: 50 });
  });

  it("maps search to the entity filter and passes list filters through", () => {
    expect(buildFactParams({ search: "  redis ", trustTiers: ["dom"], decayClasses: ["commitment"] })).toEqual({
      limit: 50,
      entity: "redis",
      trust_tiers: ["dom"],
      decay_classes: ["commitment"],
    });
  });

  it("drops a whitespace-only search", () => {
    expect(buildFactParams({ search: "   " })).toEqual({ limit: 50 });
  });

  it("only sets staged when reviewing", () => {
    expect(buildFactParams({ stagedOnly: true }).staged).toBe(true);
    expect(buildFactParams({ stagedOnly: false }).staged).toBeUndefined();
  });

  it("clamps the limit to a sane range", () => {
    expect(buildFactParams({ limit: 5000 }).limit).toBe(200);
    expect(buildFactParams({ limit: 0 }).limit).toBe(1);
  });
});

describe("trustLabel", () => {
  it("says plainly where a fact came from", () => {
    expect(trustLabel("user_stated")).toBe("you said this");
    expect(trustLabel("api")).toBe("from a connected service");
    expect(trustLabel("dom")).toBe("from a page");
    expect(trustLabel("inferred")).toBe("inferred");
  });
});

describe("originHost", () => {
  it("reduces a URL to a bare host", () => {
    expect(originHost("https://www.example.com/a/b")).toBe("example.com");
    expect(originHost("https://docs.example.co.uk/x")).toBe("docs.example.co.uk");
  });

  it("passes non-URL origins through", () => {
    expect(originHost("pane-7")).toBe("pane-7");
    expect(originHost("")).toBe("");
  });
});

describe("relativeTime", () => {
  it("uses relative wording inside a day", () => {
    expect(relativeTime(NOW - 30 * 1000, NOW)).toBe("just now");
    expect(relativeTime(NOW - 5 * 60 * 1000, NOW)).toBe("5m ago");
    expect(relativeTime(NOW - 3 * 3600 * 1000, NOW)).toBe("3h ago");
  });

  it("falls back to a short date beyond a day", () => {
    expect(relativeTime(NOW - 48 * 3600 * 1000, NOW)).toMatch(/\w/);
    expect(relativeTime(NOW - 48 * 3600 * 1000, NOW)).not.toMatch(/ago/);
  });

  it("never renders a negative age from clock skew", () => {
    expect(relativeTime(NOW + 60_000, NOW)).toBe("just now");
  });

  it("reports a missing timestamp honestly", () => {
    expect(relativeTime(0, NOW)).toBe("unknown time");
  });
});

describe("formatSourceChip", () => {
  it("shows the host for browser sources", () => {
    const chip = formatSourceChip(
      { episodeId: "e1", source: "browser", origin: "https://www.example.com/page", ts: NOW - 3600 * 1000 },
      NOW,
    );
    expect(chip).toBe("example.com, 1h ago");
  });

  it("shows the surface name for non-browser sources", () => {
    const chip = formatSourceChip(
      { episodeId: "e2", source: "terminal", origin: "pane-3", ts: NOW - 2 * 3600 * 1000 },
      NOW,
    );
    expect(chip).toBe("terminal, 2h ago");
  });

  it("degrades when provenance is incomplete", () => {
    expect(formatSourceChip({ episodeId: "e3", source: "", origin: "", ts: 0 }, NOW)).toBe("unknown, unknown time");
    expect(formatSourceChip({ episodeId: "e4", source: "browser", origin: "", ts: NOW }, NOW)).toBe("a page, just now");
  });
});

describe("formatBytes", () => {
  it("scales units", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MB");
    expect(formatBytes(3 * 1024 * 1024 * 1024)).toBe("3.0 GB");
  });
});

describe("statusFrom", () => {
  it("flattens the backend's nested counts shape", () => {
    const raw = {
      db_path: "/x/graph.db",
      db_bytes: 147456,
      schema_version: 3,
      counts: {
        episodes: 12,
        entities: 5,
        facts: 3,
        quarantine: 1,
        episodes_unprocessed: 4,
        staged_facts: 2,
      },
    };
    expect(statusFrom(raw)).toEqual({
      episodes: 12,
      unprocessed: 4,
      facts: 3,
      entities: 5,
      staged: 2,
      quarantined: 1,
      dbBytes: 147456,
    });
  });

  it("degrades to zeros when the shape is unexpected", () => {
    expect(statusFrom({} as Record<string, unknown>).facts).toBe(0);
    expect(statusFrom({ counts: null } as unknown as Record<string, unknown>).staged).toBe(0);
  });
});

describe("cleanTerminalText", () => {
  it("removes powerline prompt glyphs but keeps the command", () => {
    const raw = "\uE0B0\uF07B ~/Docu/P/Even \uE0A0 even-context *1\n\uF0A9 ls   admin   branding";
    const out = cleanTerminalText(raw);
    expect(out).not.toMatch(/[\uE000-\uF8FF]/);
    expect(out).toContain("~/Docu/P/Even");
    expect(out).toContain("even-context *1");
    expect(out).toContain("ls admin branding");
  });

  it("drops control bytes and leaves ordinary text alone", () => {
    expect(cleanTerminalText("\u001b[0mhello")).toBe("hello");
    expect(cleanTerminalText("plain output")).toBe("plain output");
  });
});
