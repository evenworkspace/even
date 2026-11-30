# Headless CI mode: `even run`

`even run` executes one governed agent task without opening the desktop app. It is the "governed agents in CI" surface: the same briefing, worktree isolation, board claim, and tamper-evident audit trail an agent gets when launched from the Even UI, driven from a terminal or a CI job, ending in a machine-readable summary and a meaningful exit code.

```
even run --task "Fix the failing unit test in src/lib/dates.ts" --json
```

The Even binary itself dispatches the mode: when `argv[1]` is `run`, the process executes the task and exits before any window, webview, or tray is created. The `even` shim installed on PATH (`~/.local/bin/even` on macOS, `even.cmd` in `WindowsApps` on Windows) passes `run` invocations through to the binary in the current terminal so output streams and the exit code propagates; every other invocation still opens the app.

## Usage

```
even run --task "..." [OPTIONS]

--task TEXT        the task to run (required)
--cwd PATH         repo/folder to run against (default: current directory)
--agent NAME       claude | codex | opencode (default: claude)
--policy FILE      JSON file with extra deny/allow rules for this run
--no-worktree      run directly in --cwd instead of an isolated git worktree
--timeout MINUTES  kill the agent after this long (default: 30)
--json             emit the final run summary as one JSON line on stdout
```

Progress and diagnostics go to stderr; the agent's own output is inherited, so CI logs show the agent working live. With `--json`, the last line the process writes to stdout is the summary object.

## What a headless run gets

- **The same briefing as a UI launch.** Identity, the project's shared memory, and the active board claims are assembled by the exact same code path (`agent_run.rs`), plus a headless section stating the run is unattended and listing the denied tools.
- **Worktree isolation by default.** If `--cwd` is a git repo, the run happens in a fresh worktree on branch `even/ci-<timestamp>` under `~/.even/worktrees/`. The agent commits there; your checkout is untouched. `--no-worktree` opts out.
- **A board claim.** The task is claimed on the shared termem board under the run's identity and resolved with a "done" post when the run ends, so parallel agents (UI or CI) can avoid collisions.
- **Audit ledger entries.** `launch` and `run_end` are appended to the tamper-evident, hash-chained audit ledger (the same one the desktop app writes and verifies). The summary carries the resulting ledger head hash: the artifact proving "this run is in the ledger at hash X".
- **A record in the Agents panel.** The run is appended to `~/.even/agents.json` as an ended run, so it can be reviewed or resumed in the app later.

## Exit codes

| Code | Meaning |
| ---- | ------- |
| 0    | agent finished and exited 0 |
| N    | agent exited N (passed through unchanged) |
| 124  | `--timeout` expired; the agent was killed |
| 2    | usage or config error: bad flags, unparseable `--policy` file, bad `--cwd`, agent CLI not installed |

A policy file that fails to parse (or contains an unknown field) exits 2 **before** the agent is spawned or anything is claimed.

## The JSON summary

```json
{
  "run_id": "ci-1752754123456",
  "agent": "claude",
  "cwd": "/home/runner/work/repo",
  "worktree": "/home/runner/.even/worktrees/repo-ci-1752754123456",
  "branch": "even/ci-1752754123456",
  "exit_code": 0,
  "timed_out": false,
  "duration_ms": 184223,
  "audit_head_seq": 512,
  "audit_head_hash": "9f3ab2..."
}
```

Without `--json` the same facts print as human-readable `even run:` lines, including the audit head.

## Policy file

`--policy file.json` layers extra rules on top of the headless defaults. Shape:

```json
{
  "deny": ["network", "git_push", "Bash(docker:*)"],
  "allow": ["WebFetch(domain:docs.rs)", "Bash(npm test:*)"]
}
```

- Entries are Claude Code tool permission patterns: a bare tool name (`WebFetch`), or a scoped pattern (`Bash(git push:*)`, `Read(**/.pem)`).
- Shorthand aliases expand before merging: `network` (WebFetch + WebSearch), `git_push` (`Bash(git push:*)`), `shell` (all Bash), `edits` (Edit + Write).
- Deny beats allow when both name the same pattern.
- A scoped allow lifts the matching broad default deny: allowing `WebFetch(domain:docs.rs)` removes the default blanket `WebFetch` deny, and only that domain becomes callable (everything else stays auto-denied by default mode).
- Unknown top-level fields are rejected (exit 2) so a typo like `"denny"` cannot silently drop rules.

### Headless defaults (no policy file)

Allowed: `Read, Glob, Grep, LS, Edit, Write, Bash` (local dev work: read, edit, build, test, commit).

Denied: `WebFetch`, `WebSearch`, `Bash(git push:*)`, `Bash(sudo:*)`, and every file tool against credential paths (`**/.env`, `**/.env.*`, `**/.ssh/**`, `**/.aws/**`, `**/.git-credentials`, `**/.netrc`).

## Security model

- **Never prompts.** The claude agent runs in non-interactive print mode with `--permission-mode default`: any tool outside the allow list resolves as a deny and the run continues. There is no approval UI to wait on and no fallback to "ask".
- **The desktop approval gate is deliberately not engaged.** UI-launched agents use a PreToolUse hook that pauses risky commands for one-click approval in the app; that hook fails open when the app is unreachable, which is exactly wrong for CI. Headless runs therefore do not set the hook's trigger env; enforcement comes only from the deny-by-default permission flags.
- **What the agent can do:** read/edit files in its (worktree) cwd, run shell commands (build, test, `git commit` to its own branch).
- **What it cannot do (by default):** push, sudo, fetch or search the open web, or read credential files. Tighten further, or selectively re-open, with `--policy`.
- **Agent-specific enforcement scope:** the deny/allow lists bind natively for `claude`. `codex` and `opencode` have no per-tool permission flags; they run with the same bypass flags a UI launch uses and receive the policy as briefing text only. For strict CI policy enforcement, use `--agent claude`.
- **Tamper evidence, not sandboxing.** The ledger records that the run happened and how it ended; it is hash-chained and verifiable (`even_agent_audit_verify` in the app). OS-level syscall sandboxing is not part of this mode.

## GitHub Actions example

```yaml
name: governed-agent-task
on: workflow_dispatch

jobs:
  agent:
    runs-on: macos-latest      # or a self-hosted runner with Even + an agent CLI
    steps:
      - uses: actions/checkout@v4

      - name: Install the agent CLI
        run: npm install -g @anthropic-ai/claude-code

      - name: Write run policy
        run: |
          cat > ci-policy.json <<'EOF'
          { "deny": ["network", "git_push"] }
          EOF

      - name: Run the governed task
        env:
          ANTHROPIC_API_KEY: ${{ secrets.ANTHROPIC_API_KEY }}
        run: |
          /Applications/Even.app/Contents/MacOS/even run \
            --task "Update the CHANGELOG for the latest release" \
            --cwd "$GITHUB_WORKSPACE" \
            --policy ci-policy.json \
            --timeout 20 \
            --json | tee run-output.log
          tail -n 1 run-output.log > even-run.json

      - name: Upload the audit record
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: even-run-audit
          path: even-run.json
```

The uploaded `even-run.json` carries the run id, outcome, and the audit ledger head hash. Anyone with access to the runner's ledger (`~/.even/agent-packages/audit/`) can verify the chain up to that hash.

## Generic CI (any runner)

```sh
# 1. check out the repo
git clone "$REPO_URL" work && cd work

# 2. run the task; capture the summary
even run --task "$TASK" --cwd "$PWD" --timeout 30 --json | tee out.log
code=$?
tail -n 1 out.log > even-run.json

# 3. archive even-run.json as a build artifact, then gate on the exit code
exit $code
```

Notes:

- The runner needs the Even binary and at least one agent CLI (`claude`, `codex`, or `opencode`) on PATH, with its credentials provided via the CLI's own environment variables.
- The run's work lands on branch `even/ci-<ts>` in a worktree under `~/.even/worktrees/`; a follow-up step can push that branch or open a PR (the agent itself cannot push under the default policy).
- On Windows the release binary is built for the GUI subsystem, so agent output is not attached to the console; exit codes and the summary file still work. Use `--json` with output redirection, or a debug build, when you need the stream.
