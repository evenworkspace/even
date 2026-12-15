// The Even theme, handed to sandboxed stage apps. A sandboxed frame is its
// own origin and cannot read the parent's CSS, so the stage writes the
// current theme into the top of the app's document as --even-* variables
// plus a quiet base style. CSS only: nothing here gives the frame any
// access, and the sandbox stays "allow-scripts".

/** Each --even-* variable and the app variable it copies. */
export const STAGE_THEME_VARS: Record<string, string> = {
  "--even-bg": "--background",
  "--even-fg": "--foreground",
  "--even-card": "--card",
  "--even-muted": "--muted",
  "--even-muted-fg": "--muted-foreground",
  "--even-border": "--border",
  "--even-primary": "--primary",
  "--even-primary-fg": "--primary-foreground",
  "--even-accent": "--accent",
  "--even-success": "--success",
  "--even-warning": "--warning",
  "--even-danger": "--destructive",
  "--even-radius": "--radius",
  "--even-font": "--ui-font-sans",
  "--even-mono": "--ui-font-mono",
  "--even-border-width": "--border-width",
};

/** A value safe to place inside a style element: no tag or rule breaks. */
export function cleanCssValue(v: string): string {
  return v.replace(/[<>{}]/g, "").replace(/\s+/g, " ").trim().slice(0, 400);
}

/** The style text for a theme. Base rules use :where() so any style the
 *  app writes itself wins over them. */
export function stageThemeCss(values: Readonly<Record<string, string>>, dark: boolean): string {
  const vars = Object.keys(STAGE_THEME_VARS)
    .map((k) => {
      const v = cleanCssValue(values[k] ?? "");
      return v ? `${k}:${v};` : "";
    })
    .join("");
  return (
    `:root{color-scheme:${dark ? "dark" : "light"};${vars}}` +
    ":where(html){background:var(--even-bg);color:var(--even-fg);font-family:var(--even-font);}" +
    ":where(body){background:var(--even-bg);color:var(--even-fg);font-family:var(--even-font);font-size:14px;line-height:1.5;}" +
    ":where(a){color:var(--even-primary);}" +
    ":where(code,pre,kbd,samp){font-family:var(--even-mono);}" +
    ":where(button){font:inherit;cursor:pointer;color:var(--even-primary-fg);background:var(--even-primary);" +
    "border:var(--even-border-width,1px) solid transparent;border-radius:var(--even-radius);padding:.4em .9em;}" +
    ":where(input,select,textarea){font:inherit;color:var(--even-fg);background:var(--even-card);" +
    "border:var(--even-border-width,1px) solid var(--even-border);border-radius:var(--even-radius);padding:.35em .6em;}" +
    ":where(hr){border:0;border-top:var(--even-border-width,1px) solid var(--even-border);}"
  );
}

/** The message the stage posts into an app or embed frame when the theme
 *  changes. Apps get it applied for them; an embedded site may listen too. */
export const THEME_MESSAGE = "even-theme";

/** The message body for a theme: the style text plus the raw variables. */
export function themeMessage(values: Readonly<Record<string, string>>, dark: boolean) {
  const vars: Record<string, string> = {};
  for (const k of Object.keys(STAGE_THEME_VARS)) {
    const v = cleanCssValue(values[k] ?? "");
    if (v) vars[k] = v;
  }
  return { type: THEME_MESSAGE, css: stageThemeCss(values, dark), vars, dark };
}

// Swaps the theme style in place when the stage posts a new theme, so a
// theme switch restyles a running app without reloading it (and losing its
// state). Only messages from the stage itself are taken.
const THEME_LISTENER =
  `<script id="even-theme-listener">addEventListener("message",function(e){` +
  `if(e.source!==parent)return;var d=e.data;` +
  `if(!d||d.type!=="${THEME_MESSAGE}"||typeof d.css!=="string")return;` +
  `var s=document.getElementById("even-theme");if(s)s.textContent=d.css;});</script>`;

/** The app's document with the theme style placed first in its head, after
 *  any doctype (a style before the doctype would switch the page into
 *  quirks mode). A tiny listener follows it so later theme changes apply
 *  without a reload. */
export function themedSrcDoc(html: string, css: string): string {
  if (!css) return html;
  const tag = `<style id="even-theme">${css}</style>${THEME_LISTENER}`;
  const head = /<head(\s[^>]*)?>/i.exec(html);
  if (head) {
    const at = head.index + head[0].length;
    return html.slice(0, at) + tag + html.slice(at);
  }
  const doctype = /^\s*<!doctype[^>]*>/i.exec(html);
  if (doctype) {
    const at = doctype[0].length;
    return html.slice(0, at) + tag + html.slice(at);
  }
  return tag + html;
}

/** The current theme, read from the live page. */
export function readStageTheme(): { values: Record<string, string>; dark: boolean } {
  const values: Record<string, string> = {};
  if (typeof document === "undefined") return { values, dark: false };
  const style = getComputedStyle(document.body ?? document.documentElement);
  for (const [even, app] of Object.entries(STAGE_THEME_VARS)) {
    values[even] = style.getPropertyValue(app).trim();
  }
  return { values, dark: document.documentElement.classList.contains("dark") };
}
