# Agent Scoreboard

Even runs Claude Code, Codex and OpenCode side by side, so it can answer a
question no single-agent tool can: which agent actually works best in your
codebase? The scoreboard turns every finished agent run into one outcome
record, aggregates them per agent and per folder, and surfaces the leader
where you pick an agent to launch.

## Privacy

Everything is local. The store lives under `~/.even`, is written and read only
by the Even app on this machine, and nothing in the scoreboard path makes a
network call or leaves the device. Records hold the task text you typed, run
ids, folder paths, timestamps, git stats and shas: no terminal output, no file
contents, no secrets.

## Data model

Store: `~/.even/scoreboard.jsonl`, append-only JSONL, one JSON object per
line. The newest record per `run_id` wins, with one exception: a `discarded`
record can only be replaced by `merged` (a slow background classifier must
not resurrect work the user threw away).

| Field | Meaning |
| --- | --- |
| `run_id` | The run's id (`run-N` for UI runs, `ci-<ts>` for headless runs) |
| `agent_id` | `claude`, `codex` or `opencode` |
| `folder` | The folder the agent was launched against (`repo_cwd`), the grouping key |
| `task` | The task text given to the agent |
| `started_at`, `ended_at`, `duration_ms` | Wall-clock ms timestamps |
| `result` | See classification below |
| `reason` | How the record was written: `stopped`, `restart`, `discarded`, `headless_ok`, `headless_failed`, `headless_timeout`, `merge_detected`, `backfill` |
| `files`, `insertions`, `deletions` | Diff stat of the run's tree vs its base sha |
| `commits` | Commits the run made on top of its base |
| `branch`, `head_sha` | The run's branch and its tip sha at record time, so a later merge is still detectable after the branch is deleted |
| `source` | `ui`, `headless` or `backfill` |

## Result classification

Computed in `src-tauri/src/scoreboard.rs` (`classify`, unit tested), from
facts gathered with plain git commands at record time. Precedence, first
match wins:

1. `timeout`: the headless runner killed the run at its deadline.
2. `error`: the agent process exited non-zero or failed to spawn (headless).
3. `merged`: an isolated run whose commits are reachable from the repo's
   current HEAD. Only isolated runs (worktree different from the repo) can be
   merged; a non-isolated run commits straight into the repo and stays
   `committed`.
4. `committed`: the run produced work. Commits on its branch, or uncommitted
   edits in its tree (diff files > 0).
5. `clean`: base was known and the tree shows no changes.
6. `unknown`: not enough data to tell (mostly backfilled history).

`discarded` is an override, not a classification: when the user discards a
run, the record becomes `discarded` unless the work was already merged.

The base sha (what the run's work is measured against) comes from the flight
recording's `start` event when one exists, else the merge-base of the
worktree and the repo HEAD. Merges usually happen after the run ends, so
every scoreboard read re-checks the most recent `committed` isolated runs
(capped at 25 git calls) and upgrades records whose `head_sha` has become
reachable from the repo's HEAD, persisting the upgrade with reason
`merge_detected`.

Cost and token counts are not captured: none of the three agent CLIs exposes
them cheaply at run end, and the scoreboard deliberately builds no cost
plumbing of its own.

## Capture points

All hooks are additive and best-effort; a scoreboard failure can never break
or slow a run.

- `agent_run.rs agent_stop`: a UI run stopped (user stop or pane exit).
  Reason `stopped`.
- `agent_run.rs AgentRunState::load`: restart reconciliation. Runs that were
  live when the previous backend died are recorded with reason `restart`.
- `agent_run.rs agent_discard`: the discard override described above.
- `headless.rs run_headless`: `even run` CI runs, recorded inline with the
  real exit code and timeout flag before the process exits.

## Backfill

On the first read the store is built once from history that already exists:

- the hash-chained audit ledger's `AgentRun` entries (read-only) pair
  `launch` and `run_end` events for agent, folder and timestamps;
- `~/.even/agents.json` contributes task, branch and start times;
- flight recordings (`~/.even/recordings/<run_id>.jsonl`, read-only)
  contribute base shas, end timestamps and diff stats.

Backfilled records that cannot be classified stay `unknown` rather than
guessing. Runs whose branch still exists get real git facts resolved
(commits, diff, merged) at backfill time. The store file itself is the done
marker, so backfill runs exactly once.

## Aggregation and the best-agent hint

Aggregation is pure frontend logic in `src/lib/scoreboardCore.ts` (unit
tested in `scoreboardCore.test.ts`):

- A run counts as **kept** when its result is `merged` or `committed`.
- A run is **scored** when its result is anything except `unknown`.
- Success rate = kept / scored. `discarded`, `timeout`, `error` and `clean`
  all count against it.
- Median duration is taken over runs with a positive duration.

The best-agent hint only appears when there is a real comparison: at least
two agents have scored runs in scope, and the leader has at least three.
Ties on success rate go to the faster median duration.

## UI

- **Scoreboard sidebar section** (`src/components/ScoreboardSection.tsx`):
  per-agent aggregates (runs, kept rate, median duration, diff volume in the
  row tooltip), scoped to the selected folder or all folders, a leader line,
  and the most recent runs with result badges. Data loads on expand and
  refreshes every 30 seconds while open.
- **Launch dialog hint** (`src/components/LaunchAgentDialog.tsx`): one small
  line under the agent picker, for example "Claude Code has the best record
  in this folder: 80% of 12 runs kept." Clicking it selects that agent; the x
  dismisses it permanently (stored in localStorage, it never comes back).

## Code map

- `src-tauri/src/scoreboard.rs`: store, classification, capture, backfill,
  lazy merge detection, the `scoreboard_runs` command. Unit + end-to-end
  tests live in the same file.
- `src/lib/scoreboardCore.ts`: record types, aggregation, best-agent pick,
  formatting. Tested in `scoreboardCore.test.ts`.
- `src/lib/scoreboard.ts`: the invoke wrapper.
- `src/components/ScoreboardSection.tsx`: the sidebar panel.
