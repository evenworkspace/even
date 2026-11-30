// WKWebView copy/download shims for the app's own UI.
//
// The wry webview neither implements the async clipboard API reliably nor
// handles clicks on `<a download href="blob:...">` anchors (it has no download
// delegate for the main window), so the copy/download buttons that streamdown
// renders on chat code blocks silently do nothing. Route both through paths
// that work everywhere: a Rust command for copy, a Rust command for saves.
//
// Downloads have one extra trap: streamdown revokes the blob URL synchronously
// right after `a.click()` returns, so any async fetch of the href loses the
// race and fails. We keep a registry of Blob objects by URL (populated by
// patching URL.createObjectURL) and grab the Blob synchronously inside the
// click, before the revoke can run.
import { invoke } from "@tauri-apps/api/core";

function execCommandCopy(text: string): boolean {
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.focus();
  ta.select();
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } catch {
    ok = false;
  }
  ta.remove();
  return ok;
}

async function blobToB64(blob: Blob): Promise<string> {
  const buf = new Uint8Array(await blob.arrayBuffer());
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < buf.length; i += chunk) {
    bin += String.fromCharCode(...buf.subarray(i, i + chunk));
  }
  return btoa(bin);
}

// One reusable chip anchored bottom-center: chat saves are otherwise silent
// (the file lands in ~/Downloads with no visible cue). Clicking reveals the
// file in the OS file manager.
let saveToast: HTMLDivElement | null = null;
let saveToastTimer = 0;
function showSaveToast(text: string, path: string | null): void {
  saveToast?.remove();
  const el = document.createElement("div");
  saveToast = el;
  el.textContent = text;
  if (path) {
    el.title = "Show in folder";
    el.addEventListener("click", () => {
      void invoke("download_reveal", { path }).catch(() => {});
      el.remove();
    });
  }
  Object.assign(el.style, {
    position: "fixed",
    bottom: "24px",
    left: "50%",
    transform: "translateX(-50%)",
    zIndex: "9999",
    padding: "6px 12px",
    borderRadius: "8px",
    border: "1px solid var(--border, rgba(127,127,127,0.4))",
    background: "var(--popover, #222)",
    color: "var(--popover-foreground, #eee)",
    font: "12px var(--ui-font, system-ui)",
    boxShadow: "0 4px 16px rgba(0,0,0,0.25)",
    cursor: path ? "pointer" : "default",
    opacity: "0",
    transition: "opacity 150ms ease",
  } as Partial<CSSStyleDeclaration>);
  document.body.appendChild(el);
  requestAnimationFrame(() => (el.style.opacity = "1"));
  window.clearTimeout(saveToastTimer);
  saveToastTimer = window.setTimeout(() => {
    el.style.opacity = "0";
    window.setTimeout(() => el.remove(), 200);
  }, 5000);
}

async function saveBlobAs(name: string, blob: Blob): Promise<void> {
  try {
    const path = await invoke<string>("download_save_data", { name, dataB64: await blobToB64(blob) });
    const parts = path.split("/");
    const file = parts.pop() || name;
    const folder = parts.pop() || "Downloads";
    showSaveToast(`Saved to ${folder} · ${file}`, path);
  } catch (err) {
    console.error("[webviewShims] download failed", err);
    showSaveToast("Download failed", null);
  }
}

// Fallback for data: hrefs (content lives in the URL itself, no revoke race)
// and blob: URLs that predate the registry.
async function saveAnchorHref(name: string, href: string): Promise<void> {
  try {
    await saveBlobAs(name, await (await fetch(href)).blob());
  } catch (err) {
    console.error("[webviewShims] download failed", err);
  }
}

function isDataAnchor(a: HTMLAnchorElement): boolean {
  const href = a.href || "";
  return (
    a.hasAttribute("download") &&
    (href.startsWith("blob:") || href.startsWith("data:"))
  );
}

export function installWebviewShims(): void {
  // --- blob registry: URL.createObjectURL/revokeObjectURL bookkeeping ---
  const blobUrls = new Map<string, Blob>();
  const nativeCreateObjectURL = URL.createObjectURL.bind(URL);
  URL.createObjectURL = ((obj: Blob | MediaSource) => {
    const url = nativeCreateObjectURL(obj as Blob);
    if (obj instanceof Blob) {
      // No count-based eviction: revokeObjectURL removes entries, so the
      // registry mirrors the platform's own set of live object URLs (which
      // already pin the Blob data); evicting early would re-expose downloads
      // to the revoke race this shim exists to fix.
      blobUrls.set(url, obj);
    }
    return url;
  }) as typeof URL.createObjectURL;
  const nativeRevokeObjectURL = URL.revokeObjectURL.bind(URL);
  URL.revokeObjectURL = (url: string) => {
    blobUrls.delete(url);
    nativeRevokeObjectURL(url);
  };

  // --- clipboard: the Rust command is authoritative; the webview API is not ---
  const native = navigator.clipboard?.writeText?.bind(navigator.clipboard);
  const writeText = async (text: string): Promise<void> => {
    try {
      await invoke("clipboard_write_text", { text });
      return;
    } catch {
      // Not running under Tauri (theme demo in a plain browser) or the helper
      // failed; fall through to the in-page paths.
    }
    if (native) {
      try {
        await native(text);
        return;
      } catch {
        // WKWebView rejects without a paste-permission grant; fall through.
      }
    }
    if (!execCommandCopy(text)) throw new Error("copy failed");
  };
  const nativeWrite = navigator.clipboard?.write?.bind(navigator.clipboard);
  const write = async (items: ClipboardItem[]): Promise<void> => {
    // Prefer the text/plain part through the reliable path; rich parts only
    // matter for paste targets outside the app, where text still works.
    for (const item of items ?? []) {
      if (item.types?.includes("text/plain")) {
        const text = await (await item.getType("text/plain")).text();
        await writeText(text);
        return;
      }
    }
    if (nativeWrite) {
      await nativeWrite(items);
      return;
    }
    throw new Error("clipboard write failed");
  };
  try {
    if (navigator.clipboard) {
      Object.defineProperty(navigator.clipboard, "writeText", { value: writeText, configurable: true });
      Object.defineProperty(navigator.clipboard, "write", { value: write, configurable: true });
    } else {
      Object.defineProperty(navigator, "clipboard", {
        value: { writeText, write },
        configurable: true,
      });
    }
  } catch {
    // Instance patch refused: last resort, patch the prototype.
    const proto = (window as { Clipboard?: { prototype?: object } }).Clipboard?.prototype;
    if (proto) {
      Object.defineProperty(proto, "writeText", { value: writeText, configurable: true });
      Object.defineProperty(proto, "write", { value: write, configurable: true });
    }
  }

  // --- downloads: intercept blob:/data: anchor downloads ---
  const saveFromAnchor = (a: HTMLAnchorElement): void => {
    const name = a.getAttribute("download") || "download";
    const blob = blobUrls.get(a.href);
    if (blob) {
      // Synchronous grab: the caller may revoke the URL as soon as we return,
      // but we already hold the Blob itself.
      void saveBlobAs(name, blob);
    } else {
      void saveAnchorHref(name, a.href);
    }
  };
  // Programmatic `a.click()` (streamdown's download buttons) never reaches
  // document listeners when the anchor is detached, so patch the prototype…
  const nativeClick = HTMLAnchorElement.prototype.click;
  HTMLAnchorElement.prototype.click = function (this: HTMLAnchorElement) {
    if (isDataAnchor(this)) {
      saveFromAnchor(this);
      return;
    }
    return nativeClick.call(this);
  };
  // …and catch real user clicks on rendered anchors in capture phase.
  document.addEventListener(
    "click",
    (e) => {
      const a = (e.target as HTMLElement | null)?.closest?.("a[download]");
      if (a instanceof HTMLAnchorElement && isDataAnchor(a)) {
        e.preventDefault();
        e.stopPropagation();
        saveFromAnchor(a);
      }
    },
    true
  );
}
