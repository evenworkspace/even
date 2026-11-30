import { useEffect } from "react";
import { currentThemePalette } from "./pagerTheme";
import { pagerSetAppearance } from "./pager";

// Keep the Agent Pager's stored theme in step with the desktop. This is the
// cheap half of live theme matching: the desktop pushes its palette only when
// the theme actually changes (an event, never a poll), and the phone picks it up
// from the gate requests it already receives, so there is no phone-side listener
// or persistent connection. Push once on startup so a gate fired before any
// theme change still carries the current look.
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
    return () => {
      if (timer) clearTimeout(timer);
      window.removeEventListener("even:themechange", push);
      window.removeEventListener("even:theme", push);
    };
  }, []);
}
