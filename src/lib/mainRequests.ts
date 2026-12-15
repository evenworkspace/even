// What the assistant's own window asks of the main one (assistantWindow.ts).

import { closeAssistantWindow, showMainWindow, WORKSPACE_EVENTS, type MainRequest } from "@/lib/assistantWindow";
import { switchMode } from "@/lib/ea";
import { OPEN_URL_EVENT, openInEvenBrowser } from "@/lib/openInBrowser";
import { emitShortcut } from "@/lib/shortcuts";

/** Put the assistant back into the main window, on screen. */
export async function attachAssistant() {
  await closeAssistantWindow();
  switchMode("assistant");
  void showMainWindow();
}

/** Shortcuts the assistant's window passes on: `true` ones open something
 *  here, so this window comes to the front. The rest (panes, browser tabs)
 *  stay out: nobody presses Cmd+T in a chat to open a tab behind it. */
export const FORWARDED: Record<string, boolean> = {
  "command-palette": true,
  "shortcuts-help": true,
  "check-updates": true,
  "add-app": true,
  "add-mcp": true,
  "add-skill": true,
  "toggle-left": false,
  "toggle-terminal": false,
  "open-code": false,
  "open-browser": false,
  "open-agent": false,
  "open-memory": false,
  "open-computer": false,
  "theme-mode": false,
  "launch-agent": true,
  "manage-worktrees": true,
};
/** The dialogs of the settings menu, and what the user has over there. */
const OPENS = /^(show-|app:|section:|space:|run:|start:)/;
export const isForwarded = (id: string) => id in FORWARDED || OPENS.test(id) || /^(layout-\d+$|theme:)/.test(id);

/** Events that only change a selection leave the windows as they are. */
const QUIET = new Set<string>(["even:pin-folder", "even:select-folder"]);

export function onMainRequest(r: MainRequest) {
  switch (r.do) {
    case "workspace":
      switchMode("workspace");
      void showMainWindow();
      break;
    case "attach":
      void attachAssistant().catch(() => {});
      break;
    case "shortcut":
      if (!isForwarded(r.id)) break;
      if (FORWARDED[r.id] || OPENS.test(r.id)) void showMainWindow();
      emitShortcut(r.id);
      break;
    case "event":
      if (!(WORKSPACE_EVENTS as readonly string[]).includes(r.name)) break;
      if (!QUIET.has(r.name)) {
        switchMode("workspace");
        void showMainWindow();
      }
      if (r.name === OPEN_URL_EVENT) openInEvenBrowser(String(r.detail ?? ""));
      else window.dispatchEvent(new CustomEvent(r.name, { detail: r.detail }));
      break;
  }
}
