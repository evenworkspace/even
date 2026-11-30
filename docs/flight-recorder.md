# Even Flight Recorder

Every agent run in Even becomes a replayable, exportable timeline: what the
agent did, in order, rendered as a shareable artifact. Everything is local; the
recorder makes no network calls.

## What is captured

Each run gets a JSONL timeline of timestamped events:

| Event | Source | Contents |
| --- | --- | --- |
| `start` | backend hook on launch | agent id, identity, task, working dir, branch, HEAD sha at launch |
| `term` | frontend poller (every 3s) | the terminal output appended since the last poll, redacted |
| `resume` | backend hook on resume | timestamp only |
| `end` | backend hook on stop / restart reconciliation | reason (`stopped` or `restart`) plus a git diff stat (files changed, insertions, deletions) of the run's tree vs the HEAD sha captured at launch. Committed and uncommitted changes are counted; untracked files are not |
| `capped` | recorder | written once when a recording hits its size cap; later terminal chunks are dropped, lifecycle events still land |

Terminal capture polls each live pane's scrollback buffer, diffs consecutive
snapshots (ring-buffer aware: it re-anchors on the previous snapshot's tail
when the buffer has dropped its front), and stores only the appended chunk.
Capture is strictly best-effort: every step swallows errors, a slow tick skips
instead of queuing, and nothing in the recorder can block or fail a run.

## Where files live

- Recordings: `~/.even/recordings/<run_id>.jsonl`
- Exports: your Even download folder (default `~/Downloads`), named
  `even-run-<agent>-<YYYY-MM-DD>.html` (a numeric suffix is added rather than
  overwriting an existing file).

## Retention

- Per-recording cap: 5 MB. At the cap a `capped` marker is written and further
  terminal chunks are dropped; the end event and diff stat still record.
- Single oversized chunks are trimmed to their last 128 KB before persisting.
- A run's recording is deleted when the run is discarded from the Agents panel.
- Recordings otherwise persist across restarts alongside the run records in
  `~/.even/agents.json`.

## Redaction

Terminal output may contain anything an agent printed, so secret-shaped
strings are replaced with `[REDACTED:<label>]` before they are written to
disk, and the same pass runs again at replay/export time. Patterns:

- `sk-...` API keys (OpenAI / Anthropic style, including `sk-ant-`, `sk-proj-`)
- GitHub tokens: `ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_`
- AWS access key ids: `AKIA` + 16 chars
- Slack tokens: `xoxb-`, `xoxa-`, `xoxp-`, `xoxr-`, `xoxs-`
- JWTs (three base64url segments starting `eyJ`)
- PEM private key blocks (`-----BEGIN ... PRIVATE KEY-----` through the END
  marker; an unterminated block is redacted to the end of the chunk)

Known limit: a secret that straddles two capture polls (printed exactly across
a 3-second boundary) can escape the per-chunk pass; the replay/export-time
re-pass catches it again per chunk but not across chunk boundaries. The
redaction list is deliberately conservative; add patterns in
`src/lib/recorderCore.ts` (`SECRET_PATTERNS`) with tests in
`src/lib/recorderCore.test.ts`.

## Replay

Ended runs in the sidebar Agents section get a Replay button. It opens a
dialog with:

- header: agent, task, branch, outcome, duration, diff stat
- a real terminal (xterm) that retypes the captured output as you scrub
- play/pause with 1x / 4x / 16x / 64x speeds; long idle gaps are skipped
  automatically so replay stays snappy
- milestone ticks on the scrubber and a clickable event rail

## Export and sharing

Export (in the replay dialog) writes ONE self-contained HTML file with zero
external references: xterm.js, its CSS and the fit addon are inlined, and the
redacted event timeline is embedded as JSON with a small vanilla player
(scrubber, play/pause, speed, event rail). It opens from disk in any plain
browser, offline, so it can be mailed, posted, or archived for review.
Video/GIF export is not included: the app bundles no encoder, and adding a
native video dependency was out of scope. The HTML replay is smaller,
sharper, and scrubbable; record the HTML playing with any screen recorder if
a video is ever required.

## Code map

- `src-tauri/src/recorder.rs`: persistence, lifecycle events, diff stat,
  size caps, export write. Hooked from `agent_run.rs` (single calls on
  launch/resume/stop/discard/restart reconciliation).
- `src/lib/recorderCore.ts`: pure logic (redaction, snapshot diffing, parsing,
  timeline building). Unit tested in `recorderCore.test.ts`.
- `src/lib/flightRecorder.ts`: the capture poller + recording commands.
- `src/components/RunReplay.tsx`: the replay dialog.
- `src/lib/replayExport.ts`: the self-contained HTML export template.
