import { openUrl } from "@tauri-apps/plugin-opener";
import { track } from "@/lib/telemetry";

// Single front-door for "open this URL" anywhere in Even. Instead of handing the
// link to the OS (which would launch Chrome/Safari), we open it as a tab in the
// app's own browser pane — so everything stays in-house. The primary BrowserPane
// (pane "a") listens for this event and opens the tab; App reveals the browser
// region. Non-web schemes (mailto:, tel:, …) can't be serviced by the in-app
// browser, so they fall back to the OS handler.
export const OPEN_URL_EVENT = "even:open-url";

// The browser pane is mounted lazily, so the FIRST open request fires before the
// pane's listener exists — the URL would be lost and the user would have to click
// again. We stash the request here; the pane consumes it the instant it mounts.
// Time-bounded so a stale URL never auto-opens on a later, unrelated mount.
let pending: { url: string; t: number } | null = null;
export function consumePendingOpenUrl(): string | null {
  if (!pending) return null;
  const url = Date.now() - pending.t < 8000 ? pending.url : null;
  pending = null;
  return url;
}
export function clearPendingOpenUrl() {
  pending = null;
}

export function openInEvenBrowser(url: string) {
  if (!url) return;
  const isWeb = /^https?:\/\//i.test(url) || /^about:/i.test(url);
  // The action only (whether it stayed in-app); never the URL itself.
  track("browser.opened", { inApp: isWeb });
  if (!isWeb) {
    void openUrl(url).catch(() => {});
    return;
  }
  pending = { url, t: Date.now() };
  window.dispatchEvent(new CustomEvent(OPEN_URL_EVENT, { detail: url }));
}
