// even app entry
import ReactDOM from "react-dom/client";
import "./index.css";
import { applyMode, loadMode } from "./lib/theme";
import { applyActiveTheme } from "./lib/themes/engine";
import { initSentry } from "./lib/sentry";
import { installWebviewShims } from "./lib/webviewShims";
import { installTermDrop } from "./lib/termDrop";
import { IS_ASSISTANT_WINDOW } from "./lib/assistantWindow";
import { startChatMirror } from "./lib/chatMirror";
import { startHangWatch } from "./lib/hangWatch";
import { startTermCursor } from "./lib/termCursor";
import { startUsage } from "./lib/usage";

// Make copy buttons and blob:/data: download links work inside the wry webview.
// The drag-drop and clipboard shims need the Tauri webview, so they are skipped
// when running in a plain browser (e.g. the DEV-only `?themeshell` harness).
if ("__TAURI_INTERNALS__" in window) {
  installWebviewShims();
  // Dropping a file onto a terminal pane types its shell-quoted path there.
  installTermDrop();
}

// Apply the saved theme before first paint so there's no flash of the wrong mode.
applyMode(loadMode());
// Apply the saved color/shape/font theme (CSS-var overrides) before paint too.
applyActiveTheme();

// Start frontend error capture (no-op without a DSN or consent). Non-blocking.
initSentry();
// Hang recorder, webview half: long tasks / frame gaps go to
// ~/.even/logs/hangs/hangs.jsonl (see src-tauri/src/hangs.rs).
startHangWatch();
// The terminal cursor's blink, without an endless animation.
startTermCursor();
// Counts which parts of Even are used (never what is in them).
startUsage();

// DEV-only theming harness: `?themedemo` renders the theme demo instead of the
// Tauri-gated app, so the theme engine can be verified in a plain browser.
const root = ReactDOM.createRoot(document.getElementById("root") as HTMLElement);
if (import.meta.env.DEV && location.search.includes("themeshell")) {
  import("./components/ThemeShellDemo").then(({ ThemeShellDemo }) => root.render(<ThemeShellDemo />));
} else if (import.meta.env.DEV && location.search.includes("themedemo")) {
  import("./components/ThemeDemo").then(({ ThemeDemo }) => root.render(<ThemeDemo />));
} else if (IS_ASSISTANT_WINDOW) {
  // The assistant in its own window: a live copy of the main window's chat.
  startChatMirror();
  void import("./components/AssistantWindow").then(({ AssistantWindow }) => root.render(<AssistantWindow />));
} else {
  void import("./App").then(({ default: App }) => root.render(<App />));
}
