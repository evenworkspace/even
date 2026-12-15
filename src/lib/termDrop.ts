// Drop files onto the app: the OS drag lands as a Tauri drag-drop event (the
// webview intercepts it, so HTML5 drop never fires). Over a terminal pane we
// type the shell-quoted path(s) into its PTY — like every terminal app, nothing
// is executed. Over the agent chat panel we hand the paths to the composer as
// attachments (window "even-chat-files" CustomEvent). While a drag is in
// flight, the pane/panel under the cursor gets an .even-drop-target ring so the
// user can see exactly where the files will land.
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";

const IS_WIN = typeof navigator !== "undefined" && /^Win/i.test(navigator.platform || "");

/** Quote a path for the pane's shell. POSIX shells get single-quote wrapping
 * (embedded quotes escaped); Windows shells don't understand single quotes, so
 * PowerShell/cmd get double quotes with embedded quotes doubled. */
export function shellQuote(p: string, isWin: boolean = IS_WIN): string {
  if (isWin) return `"${p.replace(/"/g, '""')}"`;
  return `'${p.replace(/'/g, `'\\''`)}'`;
}

export function resolveDropTarget(
  el: Element | null,
): { kind: "term"; id: string; container: Element } | { kind: "chat"; container: Element; target: string } | null {
  if (!el) return null;
  const pane = el.closest?.("[data-term-pane]");
  if (pane) {
    const id = pane.getAttribute("data-term-pane");
    if (id) return { kind: "term", id, container: pane };
  }
  const chat = el.closest?.("[data-chat-drop]");
  // The attribute's value names which chat it is ("assistant", or empty for
  // an agent panel), so only that composer takes the files.
  if (chat) return { kind: "chat", container: chat, target: chat.getAttribute("data-chat-drop") ?? "" };
  return null;
}

let highlightedTarget: Element | null = null;

function clearHighlight(): void {
  if (highlightedTarget) {
    highlightedTarget.classList.remove("even-drop-target");
    highlightedTarget = null;
  }
}

function setHighlight(el: Element): void {
  if (highlightedTarget === el) return;
  clearHighlight();
  el.classList.add("even-drop-target");
  highlightedTarget = el;
}

export function installTermDrop(): void {
  void getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;

    switch (payload.type) {
      case "enter":
      case "over": {
        const scale = window.devicePixelRatio || 1;
        const el = document.elementFromPoint(payload.position.x / scale, payload.position.y / scale);
        const target = resolveDropTarget(el);
        if (target) {
          // Ring the pane/panel CONTAINER, not the innermost element under the
          // cursor — the drop lands in the container, so that's what lights up.
          setHighlight(target.container);
        } else {
          clearHighlight();
        }
        break;
      }
      case "leave": {
        clearHighlight();
        break;
      }
      case "drop": {
        clearHighlight();
        const { paths, position } = payload;
        if (!paths?.length) break;
        const scale = window.devicePixelRatio || 1;
        const el = document.elementFromPoint(position.x / scale, position.y / scale);
        const target = resolveDropTarget(el);
        if (!target) break;
        if (target.kind === "term") {
          const text = paths.map((p) => shellQuote(p)).join(" ") + " ";
          void invoke("pty_write", { id: target.id, data: text });
        } else {
          window.dispatchEvent(new CustomEvent("even-chat-files", { detail: { paths, target: target.target } }));
        }
        break;
      }
    }
  });
}
