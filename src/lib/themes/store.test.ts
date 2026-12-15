import { readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it } from "vitest";
import { CUSTOM_THEMES_KEY, type Theme } from "./types";

// A localStorage stand-in with a real quota, because that is the failure mode
// that matters: WebKit refuses the write and every caller has to notice.
function installStorage(quotaBytes: number) {
  const bag = new Map<string, string>();
  const used = () => {
    let n = 0;
    for (const [k, v] of bag) n += (k.length + v.length) * 2;
    return n;
  };
  globalThis.localStorage = {
    getItem: (k: string) => bag.get(k) ?? null,
    setItem: (k: string, v: string) => {
      const after = used() - (bag.has(k) ? (k.length + bag.get(k)!.length) * 2 : 0) + (k.length + v.length) * 2;
      if (after > quotaBytes) {
        const err = new Error("QuotaExceededError");
        err.name = "QuotaExceededError";
        throw err;
      }
      bag.set(k, v);
    },
    removeItem: (k: string) => void bag.delete(k),
    clear: () => bag.clear(),
    key: (i: number) => [...bag.keys()][i] ?? null,
    get length() {
      return bag.size;
    },
  } as unknown as Storage;
  return { bag, used };
}

const PACK = join(process.cwd(), "landing", "theme-pack", "even-themes.json");
const pack: Theme[] = existsSync(PACK) ? JSON.parse(readFileSync(PACK, "utf8")) : [];
const MB = 1024 * 1024;

describe("custom theme store", () => {
  beforeEach(() => installStorage(5 * MB));

  it("stores the whole pack when there is room", async () => {
    const { loadCustomThemes, saveCustomThemes } = await import("./engine");
    saveCustomThemes(pack);
    expect(loadCustomThemes().length).toBe(pack.length);
  });

  it("the pack fits well inside a 5 MB origin budget on its own", async () => {
    const { saveCustomThemes, localStorageBytes } = await import("./engine");
    saveCustomThemes(pack);
    // Headroom matters: this shares an origin with layouts and agent chat logs.
    expect(localStorageBytes()).toBeLessThan(2 * MB);
  });

  it("REPORTS a full store instead of silently dropping the import", async () => {
    const { saveCustomThemes, ThemeStoreFullError } = await import("./engine");
    // A store already crowded by other Even state, as a real workspace is.
    installStorage(1 * MB);
    localStorage.setItem("even.agentchat.busy", "x".repeat(460_000));

    // This is the regression: it used to swallow the failure, leaving the
    // caller to report success while nothing had been written.
    expect(() => saveCustomThemes(pack)).toThrow(ThemeStoreFullError);
    expect(localStorage.getItem(CUSTOM_THEMES_KEY)).toBeNull();
  });

  it("a failed save leaves whatever was already stored untouched", async () => {
    const { saveCustomThemes, loadCustomThemes } = await import("./engine");
    installStorage(1 * MB);
    saveCustomThemes(pack.slice(0, 3));
    expect(loadCustomThemes().length).toBe(3);

    localStorage.setItem("even.agentchat.busy", "x".repeat(460_000));
    expect(() => saveCustomThemes(pack)).toThrow();
    // The three survivors are still there — a rejected import is not destructive.
    expect(loadCustomThemes().length).toBe(3);
  });

  it("keeps a theme's surfaces, motion and effect through save and load", async () => {
    const { saveCustomThemes, loadCustomThemes } = await import("./engine");
    const { neonCoast: afterglow, evergreenChristmas: winter } = await import("./presets/ambient");
    const custom = [winter, afterglow].map((t) => ({ ...t, id: `my-${t.id}`, group: "custom" as const }));
    saveCustomThemes(custom);
    const back = loadCustomThemes();
    expect(back.map((t) => t.id)).toEqual(["my-evergreen-christmas", "my-neon-coast"]);
    expect(back[0].effect).toEqual(winter.effect);
    expect(back[1].motion).toEqual(afterglow.motion);
    expect(back[1].surfaces).toEqual(afterglow.surfaces);
  });

  it("drops a stored theme whose effect is not one of Even's", async () => {
    const { saveCustomThemes, loadCustomThemes } = await import("./engine");
    const { evergreenChristmas: winter } = await import("./presets/ambient");
    saveCustomThemes([{ ...winter, id: "bad", effect: { name: "fireworks" } } as unknown as Theme]);
    expect(loadCustomThemes()).toEqual([]);
  });
});
