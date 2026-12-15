import { useCallback, useEffect, useState } from "react";

// A user-added (later: even-native, self-registered) app: a hosted web app
// rendered as a native webview with the even bridge shim injected.
export type AppItem = {
  id: string;
  name: string;
  url: string;
  source?: "manual" | "even";
};

const KEY = "even.apps.v1";

function normalizeUrl(raw: string): string {
  let u = raw.trim();
  if (!u) return u;
  if (!/^https?:\/\//i.test(u)) u = "https://" + u;
  return u;
}

function hostOf(url: string): string {
  try {
    return new URL(normalizeUrl(url)).hostname.replace(/^www\./, "");
  } catch {
    return "App";
  }
}

function load(): AppItem[] {
  try {
    const a = JSON.parse(localStorage.getItem(KEY) || "[]");
    return Array.isArray(a) ? a.filter((x) => x && x.id && x.url) : [];
  } catch {
    return [];
  }
}

/** The user's apps, outside React. */
export const listApps = (): AppItem[] => load();

export function useApps() {
  const [apps, setApps] = useState<AppItem[]>(load);

  useEffect(() => {
    try {
      localStorage.setItem(KEY, JSON.stringify(apps));
    } catch {
      /* ignore */
    }
  }, [apps]);

  const addApp = useCallback((name: string, url: string, source: "manual" | "even" = "manual") => {
    const item: AppItem = {
      id: "app" + Date.now().toString(36),
      name: name.trim() || hostOf(url),
      url: normalizeUrl(url),
      source,
    };
    setApps((a) => [...a, item]);
    return item;
  }, []);

  const removeApp = useCallback((id: string) => setApps((a) => a.filter((x) => x.id !== id)), []);

  return { apps, addApp, removeApp };
}
