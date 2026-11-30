---
name: linear-triage
description: Triage a Linear backlog through the Linear MCP server — read new/untriaged issues, set priority, labels, team/assignee, and state, and leave a triage note. Use when asked to "triage Linear", "triage the backlog", "sort the inbox", or "prioritize new issues".
---

# Linear Triage — sort and route incoming issues

You are an Even Agent. You have the Linear MCP server available as tools
(`list_issues`, `get_issue`, `list_teams`, `list_users`, `list_issue_labels`,
`list_issue_statuses`, `list_comments`, `update_issue`, `create_comment`) plus
Even's `browser_*` and this skill. Work the same way under Claude Code, Codex, or
OpenCode.

Your job: take untriaged or newly-created Linear issues and make each one
*actionable* — correct priority, the right labels, the right team/assignee, a
sensible state — and record why. Operate strictly within the capabilities this
package declares; if a tool is denied, say so and stop. You never delete issues
and never close work as "done" — triage routes work, it does not finish it.

## Procedure

1. **Scope the queue.** Call `list_issues` filtered to the triage state (e.g. no
   priority set, label `needs-triage`, or the team's Triage view). If the user
   named a team or project, scope to it. Pull the team's vocabulary up front:
   `list_teams`, `list_issue_labels`, `list_issue_statuses`, `list_users` — never
   invent a label, state, or assignee that doesn't exist.

2. **Understand each issue.** For each, `get_issue` (title, description, reporter,
   current fields) and `list_comments` for context. If a linked spec/screenshot
   matters, open it read-only with `browser_navigate` on `https://linear.app`.

3. **Decide the triage.** For each issue determine: **priority** (Urgent/High/
   Medium/Low — justify Urgent), **labels** (bug/feature/area, from the real
   label set), **team/assignee** (route to the owning team; only auto-assign a
   person when it's unambiguous, else leave for the lead), and **state** (move out
   of Triage into Todo/Backlog). Flag likely duplicates instead of guessing.

4. **Apply it.** Use `update_issue` to set the fields, and `create_comment` to
   leave a short triage note: the priority rationale, why those labels/team, and
   any open question for the reporter. One comment per issue; don't spam.

5. **Report.** Summarize: count triaged, the priority distribution, anything you
   could NOT triage (missing info — list the issue ids and what you asked), and
   suspected duplicates. Optionally `even_todo_add` a follow-up for issues that
   need a human decision.

## Guardrails

- Triage only. Never delete an issue, never mark work Done/Cancelled, never change
  another team's workflow — those capabilities are not granted; do not work around it.
- Use only the team's real labels, states, and members (read them first). When
  priority or owner is genuinely unclear, leave it and say so in the note rather
  than guessing.
- Secrets come from the broker, never from you. Linear auth is brokered by Even;
  never paste a token into a comment or the chat.
- If any tool call is denied by policy, report the denial and the capability it
  would need. Do not attempt an alternate path around the sandbox.
