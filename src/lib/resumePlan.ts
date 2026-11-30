import { invoke } from "@tauri-apps/api/core";

// Per-pane resume entries from the backend (src-tauri/src/resume_panes.rs),
// which builds the plan from the last capture of what was running in each pane
// once at launch, off the main thread. Each pane claims its own entry as it
// mounts; a pane in a folder the user opens later still finds its entry, and
// one never opened this run is carried to the next launch by the backend.

export type ResumeEntry = {
  paneId: string;
  cwd: string;
  cmd: string;
  // true: type and run (agent session resume). false: pre-type only, the
  // user presses Enter (arbitrary command, could have side effects).
  auto: boolean;
};

/** The resume entry for a pane, at most once per app run. */
export function takeResume(paneId: string): Promise<ResumeEntry | undefined> {
  return invoke<ResumeEntry | null>("pane_resume_take", { paneId })
    .then((e) => e ?? undefined)
    .catch((err) => {
      console.warn("resume: could not take the plan entry for", paneId, err);
      return undefined;
    });
}

/** POSIX single-quote escaping for paths interpolated into a typed command. */
export function shellQuote(s: string): string {
  if (/^[A-Za-z0-9_/.:=@%+,-]+$/.test(s)) return s;
  return `'${s.split("'").join(`'\\''`)}'`;
}
