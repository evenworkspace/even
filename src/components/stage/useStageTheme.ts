import { useEffect, useRef, useState, type RefObject } from "react";
import { readStageTheme, themeMessage } from "@/lib/stageTheme";
import { onThemeChange } from "@/lib/themes/engine";

type StageTheme = ReturnType<typeof themeMessage>;

/** The theme as a frame message (style text plus variables), kept current
 *  across theme and light/dark changes. */
export function useStageTheme(): StageTheme {
  const read = () => {
    const t = readStageTheme();
    return themeMessage(t.values, t.dark);
  };
  const [theme, setTheme] = useState(read);
  useEffect(() => {
    const update = () => setTheme((prev) => {
      const next = read();
      return next.css === prev.css ? prev : next;
    });
    const off = onThemeChange(update);
    const mo = new MutationObserver(update);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["class", "style"] });
    return () => {
      off();
      mo.disconnect();
    };
  }, []);
  return theme;
}

/** Posts the theme into a sandboxed frame. The frame's origin is opaque, so
 *  "*" is the only target that reaches it; the message is colours and fonts. */
export function postTheme(frame: HTMLIFrameElement | null, theme: StageTheme) {
  frame?.contentWindow?.postMessage(theme, "*");
}

export function usePostTheme(frame: RefObject<HTMLIFrameElement | null>, theme: StageTheme) {
  const first = useRef(true);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    postTheme(frame.current, theme);
  }, [frame, theme]);
}
