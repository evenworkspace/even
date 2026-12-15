import { useEffect } from "react";
import { currentThemePalette } from "./pagerTheme";
import { pagerSetAppearance } from "./pager";

// Keep the Agent Pager's stored theme in step with the desktop. The desktop
// pushes its palette only when the theme actually changes (an event, never a
// poll). The backend stores it, stamps it into gate requests, and sends every
// paired phone a sealed `theme` frame right away (and again when a phone
// reconnects). Push once on startup so a gate fired before any theme change
// still carries the current look.
export function usePagerAppearanceSync(): void {
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const push = () => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        pagerSetAppearance(currentThemePalette()).catch(() => {});
      }, 400);
    };
    push();
    window.addEventListener("even:themechange", push);
    window.addEventListener("even:theme", push);
    window.addEventListener("even:themefx", push);
    return () => {
      window.removeEventListener("even:themefx", push);
      if (timer) clearTimeout(timer);
      window.removeEventListener("even:themechange", push);
      window.removeEventListener("even:theme", push);
    };
  }, []);
}
