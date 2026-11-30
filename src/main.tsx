// even app entry
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";
import { applyMode, loadMode } from "./lib/theme";
import { applyActiveTheme } from "./lib/themes/engine";
import { initSentry } from "./lib/sentry";
import { installWebviewShims } from "./lib/webviewShims";
import { installTermDrop } from "./lib/termDrop";
import { startHangWatch } from "./lib/hangWatch";

// Make copy buttons and blob:/data: download links work inside the wry webview.
installWebviewShims();
// Dropping a file onto a terminal pane types its shell-quoted path there.
installTermDrop();

// Apply the saved theme before first paint so there's no flash of the wrong mode.
applyMode(loadMode());
// Apply the saved color/shape/font theme (CSS-var overrides) before paint too.
applyActiveTheme();

// Start frontend error capture (no-op without a DSN or consent). Non-blocking.
initSentry();
// Hang recorder, webview half: long tasks / frame gaps go to
// ~/.even/logs/hangs/hangs.jsonl (see src-tauri/src/hangs.rs).
startHangWatch();

// DEV-only theming harness: `?themedemo` renders the theme demo instead of the
// Tauri-gated app, so the theme engine can be verified in a plain browser.
const root = ReactDOM.createRoot(document.getElementById("root") as HTMLElement);
if (import.meta.env.DEV && location.search.includes("themedemo")) {
  import("./components/ThemeDemo").then(({ ThemeDemo }) => root.render(<ThemeDemo />));
} else {
  root.render(<App />);
}
