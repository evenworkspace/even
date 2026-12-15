import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { STAGE_THEME_VARS, THEME_MESSAGE, cleanCssValue, stageThemeCss, themeMessage, themedSrcDoc } from "@/lib/stageTheme";

const values = { "--even-bg": "#011423", "--even-fg": "#cbe0f0", "--even-font": 'ui-sans-serif, "Segoe UI"', "--even-radius": "0.625rem" };

describe("stage app theme", () => {
  it("writes every --even-* variable that has a value, and the colour scheme", () => {
    const css = stageThemeCss(values, true);
    expect(css).toContain(":root{color-scheme:dark;");
    expect(css).toContain("--even-bg:#011423;");
    expect(css).toContain('--even-font:ui-sans-serif, "Segoe UI";');
    expect(css).not.toContain("--even-primary:;");
    expect(stageThemeCss(values, false)).toContain("color-scheme:light");
    expect(Object.keys(STAGE_THEME_VARS)).toContain("--even-primary-fg");
  });

  it("keeps base rules weaker than the app's own", () => {
    const css = stageThemeCss(values, false);
    expect(css).toContain(":where(body)");
    expect(css).toContain(":where(button)");
    expect(css).not.toMatch(/(^|})body\{/);
  });

  it("cannot be broken out of", () => {
    expect(cleanCssValue("red}</style><script>alert(1)</script>")).toBe("red/stylescriptalert(1)/script");
    expect(stageThemeCss({ "--even-bg": "x}</style><script>" }, false)).not.toContain("</style>");
  });

  it("puts the style first in the head, after a doctype, or at the top", () => {
    const doc = themedSrcDoc("<p>Hi</p>", "C");
    const tag = doc.slice(0, doc.indexOf("<p>"));
    expect(tag.startsWith('<style id="even-theme">C</style><script id="even-theme-listener">')).toBe(true);
    expect(themedSrcDoc("<!doctype html><html><head><title>A</title></head></html>", "C")).toBe(
      `<!doctype html><html><head>${tag}<title>A</title></head></html>`,
    );
    expect(themedSrcDoc('<html><head lang="en"></head></html>', "C")).toBe(`<html><head lang="en">${tag}</head></html>`);
    expect(themedSrcDoc("<!DOCTYPE html>\n<p>Hi</p>", "C")).toBe(`<!DOCTYPE html>${tag}\n<p>Hi</p>`);
    expect(themedSrcDoc("<p>Hi</p>", "C")).toBe(`${tag}<p>Hi</p>`);
    expect(themedSrcDoc("<header>x</header>", "C")).toBe(`${tag}<header>x</header>`);
    expect(themedSrcDoc("<p>Hi</p>", "")).toBe("<p>Hi</p>");
  });

  it("restyles a running app from stage messages only", () => {
    const doc = themedSrcDoc("<p>Hi</p>", "C");
    expect(doc).toContain("e.source!==parent");
    expect(doc).toContain(`d.type!=="${THEME_MESSAGE}"`);
  });

  it("posts clean variables and the matching style", () => {
    const m = themeMessage({ "--even-bg": "#fff}", "--even-fg": "" }, true);
    expect(m.type).toBe(THEME_MESSAGE);
    expect(m.vars).toEqual({ "--even-bg": "#fff" });
    expect(m.dark).toBe(true);
    expect(m.css).toBe(stageThemeCss({ "--even-bg": "#fff}" }, true));
  });
});

describe("the assistant prompt", () => {
  it("names every theme variable a stage app can use", () => {
    const prompt = readFileSync("src-tauri/src/ea/mod.rs", "utf8");
    for (const v of Object.keys(STAGE_THEME_VARS).filter((k) => k !== "--even-border-width")) {
      expect(prompt, v).toMatch(new RegExp(`${v}[),. ]`));
    }
  });
});
