# Session survival across restarts

Status: built on `feat/session-resume` · Owner: Even · Last updated: 2026-08-11

Even restores the pane layout across restarts, but until now everything
RUNNING inside the panes died with the app: PTY masters drop on exit, the
foreground processes get SIGHUP, and the user re-launched and re-resumed
every agent by hand. This feature makes a restart (app quit, crash, or a
whole machine reboot) resume every session in the pane it was running in.

## How it works

Three stages, two of them in `src-tauri/src/resume_panes.rs`:

1. **Capture, continuously.** A poller samples every pane's foreground
   process group each 10s (tcgetpgrp on the PTY master, via portable-pty
   `process_group_leader`) and records per pane id: the CLI kind (claude /
   codex / opencode, or `cmd` for anything else), the process cwd, argv, and
   start time. Written atomically to `~/.even/pane_resume.json` (0600) only
   when content changes. Because the file always reflects "what was running
   moments ago", there is no quit hook and none is needed: clean quit, crash,
   and reboot all look the same at the next launch.

2. **Plan, once, at next launch.** A background thread builds the plan as
   the app starts, before this run captures anything (so the file it reads is
   never overwritten by the new run's still-empty panes). It opens its own
   termem index connection and refreshes it ONCE, so it has the transcripts'
   final writes from shutdown without holding the lock the Sessions sidebar
   and other main-thread commands use. Matching: same cwd + source; prefer
   the session created around the process start; else the most recently
   updated session touched during the process lifetime (covers `/resume` and
   `/clear` inside a live CLI); a session id is never assigned to two panes.
   `termem::resume::command_for` builds the exact invocation, bypass flags
   included. Unmatched agent records fall back to `claude --continue` /
   `codex resume --last` / `opencode --continue`, with the interactive picker
   for a second unmatched pane in the same directory. The capture is copied to
   `pane_resume.last.json` for debugging, not renamed away, so a crash before
   the first new capture still leaves it for the next launch.

3. **Restore, per pane.** Each restored pane claims its own entry with
   `pane_resume_take` as it mounts (`src/lib/resumePlan.ts`), waiting for the
   plan build if it is still running. TerminalPane types the command once the
   shell is ready: output went quiet and, on Unix, the shell owns the
   terminal. If the user starts typing first, nothing is typed. Panes in a
   folder the user opens later still find their entry, and captures of panes
   never opened this run are carried into every new capture (for up to two
   weeks), so a second restart or a webview reload still brings them back.

## Safety rules

- Agent session resumes run automatically: resuming a transcript is
  idempotent.
- Any other foreground command (dev server, ssh, an editor) is PRE-TYPED
  without Enter: the user confirms with one keystroke, so a restart never
  re-runs a side-effectful command on its own. Short-lived foreground
  commands (alive under 30s at capture) are not recorded at all.
- Nested shells are ignored; a pane idle at a prompt records nothing.
- The plan file is consumed on read: a capture can never replay twice.

## Known limits

- The capture poll is 10s: an agent exited within the last poll before quit
  may still be offered for resume (harmless; the CLI just resumes its last
  state or the user Ctrl-C's it).
- Pane-launched agent runs (`~/.even/agents.json`) are reconciled to
  `ended` on restart as before; the CLI session itself resumes in the pane,
  but the run record / chips do not revive. Same behavior as a manual
  sidebar resume today.
- The `EVEN_AGENT_RUN` env tag of pane-launched agents is not re-applied on
  resume (matches the existing sidebar resume path).
- Windows: `process_group_leader` returns None, so capture is a no-op there
  for now; restore is inert without a capture file.
- Running Even and Even Dev at once: both share
  `~/.even/pane_resume.json`; whichever starts first consumes it. Developer
  edge, not an end-user path.
