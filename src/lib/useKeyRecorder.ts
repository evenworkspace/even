import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { bindingFromEvent, pauseShortcuts, type Binding } from "@/lib/shortcuts";

/** While `on`, the next key pressed goes to `take` (null: Escape or Delete)
 *  and to nothing else: the app's own keys and the menu's are off. */
export function useKeyRecorder(on: boolean, take: (b: Binding | null, how: "key" | "cancel" | "clear") => void) {
  const ref = useRef(take);
  ref.current = take;
  useEffect(() => {
    if (!on) return;
    const pause = (paused: boolean) => {
      pauseShortcuts(paused);
      void invoke("menu_pause_shortcuts", { paused }).catch(() => {});
    };
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopImmediatePropagation();
      const plain = !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey;
      if (plain && e.key === "Escape") return ref.current(null, "cancel");
      if (plain && (e.key === "Backspace" || e.key === "Delete")) return ref.current(null, "clear");
      const b = bindingFromEvent(e);
      if (b) ref.current(b, "key");
    };
    pause(true);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      pause(false);
    };
  }, [on]);
}
