# Helper permissions and secrets

Helpers are the coding agents Even starts in panes: the assistant's
`even_launch_agent`, an orchestrator's workers, and the user's Launch agent
dialog. This page describes what a helper may touch and how stored credentials
stay inside Even.

## Declared up front

Every helper carries a permission set (`src-tauri/src/helper_perms.rs`),
stored on its run record in `~/.even/agents.json`:

| Field     | Meaning                                                        |
|-----------|----------------------------------------------------------------|
| `read`    | Folders it may read (`*` = anywhere). Write folders are readable too. |
| `write`   | Folders it may change (`*` = anywhere). Empty = read only.     |
| `network` | Web access (web tools, downloads from the shell).              |
| `shell`   | Shell commands.                                                |
| `tools`   | Even tool groups: browser, memory, llms, connect, email, computers, docker, agents, control. |

Presets:

| Preset     | Read          | Write         | Web | Shell | Even tools                    |
|------------|---------------|---------------|-----|-------|-------------------------------|
| `research` | its folder    | nothing       | yes | no    | browser, memory, local models |
| `edit` (default) | its folder | its folder | yes | yes   | browser, memory, local models |
| `full`     | anywhere      | anywhere      | yes | yes   | all                           |

"Its folder" is where the helper runs: its worktree when isolated. Temp space,
its own run folder (`~/.even/runs/<run>`) and Claude Code's plan files are
always usable. Credential files (`.ssh`, `.aws`, `.gnupg`, `.env*`,
`.git-credentials`, `.netrc`, Even's bridge token and Connect store) are never
readable or writable, in any preset or mode.

The assistant passes `permissions` to `even_launch_agent` (a preset plus
optional overrides). A helper started by another helper is capped to its
parent's own set (`helper_perms::cap`); it may hand a worker the fresh
worktree Even made for it. Orchestrators run with `full`.

Runs recorded before this feature migrate on load: orchestrators to `full`,
everyone else to `edit` over the folder they ran in.

## Where it is enforced

One pure function, `helper_perms::check`, decides each call. It is reached:

- Claude Code and Grok: the `even-gate.mjs` PreToolUse hook calls the bridge
  `/helper/guard`. For Claude Code helpers with scoped reads, a per-run
  `--settings` file adds a hook on read tools too. Grok has no such flag: its
  reads are not folder-scoped, but credential files are denied on its command
  line.
- OpenCode: the Even plugin (`even-gate-opencode.ts`) calls the same route.
- Even's own MCP tools (every engine, including Codex, which has no hooks):
  the `even`, `even-memory` and `even-connect` servers call `/helper/guard`
  before running a tool. Memory reads are also enforced at the bridge, which
  identifies the helper by a per-run token placed in its pane's environment.

Gemini CLI, Antigravity, GitHub Copilot CLI, Kilo and Qwen Code have no Even
hook, so Even can't check their file, shell and web calls. They start in the
mode that asks in their own pane before an edit or a command, in bypass mode
too. A helper that may neither write nor use the shell starts in the CLI's own
read-only plan mode (Gemini CLI starts in its asking mode; a resumed helper
does too). Their reads are not folder-scoped. Even's own tools are still
checked. Cursor CLI, Amp and Kimi Code can't be started by Even at all.

The engines' own flags carry the coarse posture so a helper is bounded even
where no hook runs: Codex gets a sandbox profile (`:read-only` or
`:workspace`, extra write folders, network on or off, credential denies),
OpenCode a permission config (edits, shell, web). Codex cannot turn its shell
off; its commands run inside that sandbox. Codex reads are not folder-scoped.

A call outside the set raises a "scope" approval card: Allow once, or Widen
access (adds exactly that folder, switch or tool group). The user can also
open the line under a helper's row in the Agents list to change its set at
any time. Claude Code follows a change on its next tool call; Codex and
OpenCode pick it up the next time they are resumed.

Shell commands are checked by heuristics for Claude Code (explicit paths
outside the write set, redirects, downloads when web is off). The Codex and
OpenCode sandboxes are the hard boundary for their shells.

## Bypass mode

Bypass removes prompts, not boundaries. A call inside a helper's set runs
without asking. A call outside it is denied (its scope gate is born refused),
and nothing is widened. Codex and OpenCode helpers keep their declared
sandbox under bypass. Turning bypass on releases waiting prompt gates, never
waiting scope or secret gates. Every refusal is written to the audit ledger.

## Secrets stay behind Even

`src-tauri/src/secret_guard.rs`.

- **Prompts**: a helper's task and briefing are scrubbed before anything is
  written (known secret values, then the credential-shape redactor shared
  with Telegram and the pager).
- **Environment**: a helper's pane loses inherited variables that look like
  credentials, are named like a stored Connect secret, or hold a known secret
  value. Its launch line also `unset`s those names, because the login shell
  re-reads the user's rc files. Engine keys the CLI needs to start
  (`ANTHROPIC_API_KEY` and the like) are kept; Gemini CLI, Copilot, Kilo and
  Qwen Code each keep only their own key.
- **Using a credential without seeing it**:
  - `even_secret_list`: names of stored keys.
  - `even_secret_request`: Even makes an HTTP call with `{{secret:NAME}}`
    filled in. The first use of a key with a new host asks the user ("secret"
    gate, Always allow remembers it in `~/.even/secret-hosts.json`). Keys may
    not go in the host part of the URL. The response comes back with the key
    removed.
  - `even_login_fill`: Even types a saved login into a browser tab's form.
  - Even Connect tools. Even makes the call and returns the answer, so no
    agent receives the key. A helper not given Connect services is refused.
- **Nothing comes back out**: every value Even releases on an agent's behalf is
  armed; armed values are cut from all bridge responses (so `browser_eval`
  cannot read a filled password back), from flight recordings, and from
  `even_terminal_read`.

Limits: helpers run as the user. A process that deliberately reads the
keychain or Even's files outside its tools is stopped only by the per-tool
checks (credential paths are always denied), not by an OS sandbox.
