import { useCallback, useEffect, useState } from "react";
import { basename } from "@/lib/paths";

const KEY = "termem.pins";

export interface Pin {
  path: string;
  name: string;
  /** A user-chosen folder-icon color (hex). Undefined = the default color. */
  color?: string;
}

function load(): Pin[] {
  try {
    const raw = localStorage.getItem(KEY);
    return raw ? (JSON.parse(raw) as Pin[]) : [];
  } catch {
    return [];
  }
}

export function usePins() {
  const [pins, setPins] = useState<Pin[]>(() => load());

  useEffect(() => {
    try {
      localStorage.setItem(KEY, JSON.stringify(pins));
      // Notify same-tab listeners (the workspace snapshot that feeds the Agent
      // Pager's folder picker); localStorage's own `storage` event never fires
      // in the tab that made the change.
      window.dispatchEvent(new Event("even:pins"));
    } catch {
      /* ignore */
    }
  }, [pins]);

  const pin = useCallback((path: string) => {
    setPins((p) => (p.some((x) => x.path === path) ? p : [...p, { path, name: basename(path) }]));
  }, []);

  // Pins requested from outside the sidebar (the assistant setting up a
  // company folder): `window.dispatchEvent(new CustomEvent("even:pin-folder",
  // { detail: { path, name? } }))`.
  useEffect(() => {
    const on = (e: Event) => {
      const d = (e as CustomEvent<{ path?: string; name?: string }>).detail;
      if (!d?.path) return;
      const path = d.path;
      setPins((p) => (p.some((x) => x.path === path) ? p : [...p, { path, name: d.name || basename(path) }]));
    };
    window.addEventListener("even:pin-folder", on);
    return () => window.removeEventListener("even:pin-folder", on);
  }, []);

  const unpin = useCallback((path: string) => {
    setPins((p) => p.filter((x) => x.path !== path));
  }, []);

  // Move the pin at `from` to position `to` (drag-and-drop reorder); persisted.
  const reorder = useCallback((from: number, to: number) => {
    setPins((p) => {
      if (from === to || from < 0 || to < 0 || from >= p.length || to >= p.length) return p;
      const next = p.slice();
      const [moved] = next.splice(from, 1);
      next.splice(to, 0, moved);
      return next;
    });
  }, []);

  // Set (or clear, with undefined) a pin's folder-icon color; persisted.
  const setColor = useCallback((path: string, color: string | undefined) => {
    setPins((p) => p.map((x) => (x.path === path ? { ...x, color } : x)));
  }, []);

  return { pins, pin, unpin, reorder, setColor };
}
