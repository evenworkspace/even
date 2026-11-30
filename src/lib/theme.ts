import { useCallback, useEffect, useState } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";

// Light / dark / system theme. `.dark` on <html> drives the CSS vars (see
// index.css). "system" follows the OS and updates live. The native window theme
// is set too so embedded webviews' prefers-color-scheme and native chrome track.
export type ThemeMode = "light" | "dark" | "system";

const KEY = "even.theme.v1";

export function loadMode(): ThemeMode {
  const v = localStorage.getItem(KEY);
  return v === "light" || v === "dark" || v === "system" ? v : "dark";
}

function systemDark(): boolean {
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

export function isDark(mode: ThemeMode): boolean {
  return mode === "dark" || (mode === "system" && systemDark());
}

// Apply a mode to the document + native window. Exported so it can run before
// React mounts (avoids a flash of the wrong theme).
export function applyMode(mode: ThemeMode): void {
  const dark = isDark(mode);
  document.documentElement.classList.toggle("dark", dark);
  try {
    getCurrentWebviewWindow()
      .setTheme(mode === "system" ? null : dark ? "dark" : "light")
      .catch(() => {});
  } catch {
    /* not in tauri */
  }
  // Let theme-aware widgets (Monaco, etc.) react without prop threading.
  window.dispatchEvent(new CustomEvent("even:theme", { detail: { mode, dark } }));

  // Which of the theme's two token sets is live just changed, so republish it
  // for the surfaces that render outside this origin (Even Canvas).
  void import("./themes/publish").then((m) => m.publishActiveTheme());
}

export function onThemeChange(cb: (dark: boolean) => void): () => void {
  const h = (e: Event) => cb((e as CustomEvent).detail.dark);
  window.addEventListener("even:theme", h);
  return () => window.removeEventListener("even:theme", h);
}

export function useTheme() {
  const [mode, setModeState] = useState<ThemeMode>(loadMode);

  const setMode = useCallback((m: ThemeMode) => {
    setModeState(m);
    try {
      localStorage.setItem(KEY, m);
    } catch {
      /* ignore */
    }
    applyMode(m);
  }, []);

  // Re-apply on mount, and follow OS changes while in "system".
  useEffect(() => {
    applyMode(mode);
    if (mode !== "system") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onSys = () => applyMode("system");
    mq.addEventListener("change", onSys);
    return () => mq.removeEventListener("change", onSys);
  }, [mode]);

  return { mode, setMode, dark: isDark(mode) };
}
