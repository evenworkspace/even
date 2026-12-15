import { beforeEach, describe, expect, it, vi } from "vitest";

// Even publishes its theme to disk so surfaces outside the app's origin (Even
// Canvas) can wear it. Two things have to hold: the snapshot says which mode is
// LIVE (a reader picks one of the two token sets from that flag alone), and a
// repeated apply does not rewrite the file, since applyTheme and applyMode both
// call publish on every paint.

const invoke = vi.fn((_cmd: string, _args?: { themeJson: string }) => Promise.resolve());
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: { themeJson: string }) => invoke(cmd, args),
}));

function setDark(dark: boolean) {
  const classes = new Set<string>(dark ? ["dark"] : []);
  globalThis.document = {
    documentElement: { classList: { contains: (c: string) => classes.has(c) } },
  } as unknown as Document;
}

describe("theme publishing", () => {
  beforeEach(() => {
    invoke.mockClear();
    vi.resetModules();
    setDark(true);
  });

  it("snapshots both token sets and flags the live one", async () => {
    const { activeThemeSnapshot } = await import("./publish");
    const snap = activeThemeSnapshot();
    expect(snap.dark).toBe(true);
    expect(snap.themeId).toBeTruthy();
    expect(snap.tokens.dark.background).toMatch(/^#/);
    expect(snap.tokens.light.background).toMatch(/^#/);
    expect(snap.tokens.light.background).not.toBe(snap.tokens.dark.background);
    // The mono stack must carry the glyph fallback, or a canvas app asking for
    // --cv-mono loses the powerline/nerd glyphs the rest of Even has.
    expect(snap.fonts.mono).toContain("Symbols Nerd Font Mono");
  });

  it("writes once for a repeated apply, and again when the mode flips", async () => {
    const { publishActiveTheme } = await import("./publish");
    publishActiveTheme();
    publishActiveTheme();
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke.mock.calls[0][0]).toBe("even_theme_publish");

    setDark(false);
    publishActiveTheme();
    expect(invoke).toHaveBeenCalledTimes(2);
    const payload = JSON.parse(invoke.mock.calls[1][1]!.themeJson);
    expect(payload.dark).toBe(false);
  });

  it("survives a host with no bridge", async () => {
    invoke.mockImplementationOnce(() => Promise.reject(new Error("not in tauri")));
    const { publishActiveTheme } = await import("./publish");
    expect(() => publishActiveTheme()).not.toThrow();
  });

  it("publishes a theme's clamped fx and the effects setting", async () => {
    localStorage.setItem("even.theme-id.v1", "evergreen-christmas");
    localStorage.setItem("even.theme-fx.v1", "off");
    try {
      const { activeThemeSnapshot } = await import("./publish");
      const snap = activeThemeSnapshot();
      expect(snap.themeId).toBe("evergreen-christmas");
      expect(snap.fx?.dark.effect?.name).toBe("snow");
      expect(snap.fx?.dark.surfaces.app).toMatch(/^radial-gradient\(/);
      expect(snap.fxEnabled).toBe(false);
      // Still a plain JSON object the Rust side accepts.
      expect(() => JSON.parse(JSON.stringify(snap))).not.toThrow();
    } finally {
      localStorage.removeItem("even.theme-id.v1");
      localStorage.removeItem("even.theme-fx.v1");
    }
  });

  it("omits fx for a theme without it", async () => {
    // Graphite has component styling but no surfaces, motion or effect, so its
    // snapshot must not carry an fx block.
    localStorage.setItem("even.theme-id.v1", "graphite");
    try {
      const { activeThemeSnapshot } = await import("./publish");
      const snap = activeThemeSnapshot();
      expect(snap.fx).toBeUndefined();
      expect(snap.fxEnabled).toBe(true);
    } finally {
      localStorage.removeItem("even.theme-id.v1");
    }
  });
});
