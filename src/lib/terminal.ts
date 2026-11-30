import { track } from "@/lib/telemetry";

// Open a fresh terminal pane running `command` (App listens for this and splits a
// new pane in the current folder). Used for Docker logs / exec.
export function runInNewTerminal(command: string) {
  track("terminal.opened"); // the action only; never the command text
  window.dispatchEvent(new CustomEvent("even:run-in-new-terminal", { detail: command }));
}
