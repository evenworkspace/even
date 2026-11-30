// Pure helpers for `even_launch_agent`'s reliability contract.
//
// The launch itself is asynchronous: the bridge `/control` route hands the
// action to the Even UI, which creates the worktree + backend run and mounts
// the pane. Historically the MCP tool returned immediately ("launching …") and
// never learned whether a pane actually appeared — the caller was left with no
// handle and, when the agent failed to start, no error at all (it waited on a
// result that would never come).
//
// even-browser.mjs now snapshots the fleet before asking for the launch, then
// polls until the new run registers. These helpers are the pure, testable part:
//   - pickLaunchedRun: which newly-registered run is *this* launch?
//   - looksLikeStartFailure / startFailureReason: did the pane die before its
//     agent ever ran (shell "command not found", empty session), vs. an agent
//     that ran and then finished?

const SHELL_FAILURE_PATTERNS = [
  /command not found/i,
  /: not found\b/i,
  /No such file or directory/i,
  /is not recognized as an internal or external command/i,
  /exec: .*not found/i,
  /cannot execute/i,
  /permission denied/i,
  /Traceback \(most recent call last\)/,
  /EADDRINUSE/,
  /dyld: .*not found/i,
  /Unhandled exception/i,
];

/** Did the pane's terminal show a startup failure rather than agent output? */
export function looksLikeStartFailure(output) {
  const text = typeof output === "string" ? output.trim() : "";
  if (!text) return true; // ended with nothing to show
  return SHELL_FAILURE_PATTERNS.some((re) => re.test(text));
}

/**
 * If a run ended (or produced only a shell error), return a caller-facing
 * reason. `null` means the agent is running (or ran and finished normally).
 */
export function startFailureReason(run, output) {
  if (!run) return "no run registered";
  if (run.status !== "ended") return null;
  if (looksLikeStartFailure(output)) {
    const snippet = (output || "").replace(/\s+/g, " ").trim().slice(0, 200);
    return snippet
      ? `the agent process exited before producing output (${snippet})`
      : "the agent process exited before producing any output";
  }
  return null;
}

/**
 * Find the run this launch created: newly present since `beforeRuns`, matching
 * the requested agent (and task, when given). Prefers an exact task match, a
 * cwd match when given, then a still-live run, then the most recently started.
 *
 * Ambiguity note: identity is inferred from the delta, not a request id, so two
 * concurrent launches of the SAME agent with the SAME task are indistinguishable
 * and the newest/live one wins. `cwd` narrows the pool only when it actually
 * matches (a worktree run's `repo_cwd` is the worktree, which may differ from
 * the requested folder); a future launch request-id would remove the ambiguity
 * entirely. Returns null if none registers yet.
 */
export function pickLaunchedRun(beforeRuns, afterRuns, { agentId, task, cwd } = {}) {
  const before = new Set((Array.isArray(beforeRuns) ? beforeRuns : []).map((r) => r && r.run_id).filter(Boolean));
  const fresh = (Array.isArray(afterRuns) ? afterRuns : []).filter(
    (r) => r && r.run_id && !before.has(r.run_id) && (agentId ? r.agent_id === agentId : true)
  );
  if (!fresh.length) return null;

  const taskMatches = task ? fresh.filter((r) => r.task === task) : [];
  let pool = taskMatches.length ? taskMatches : fresh;

  // Soft cwd preference: only narrow when some candidate's path actually lies
  // under the requested folder, so a mismatch never excludes the real run.
  if (!taskMatches.length && cwd) {
    const base = cwd.endsWith("/") ? cwd : cwd + "/";
    const byCwd = pool.filter((r) => {
      const p = r.repo_cwd || r.cwd;
      return typeof p === "string" && (p === cwd || p.startsWith(base));
    });
    if (byCwd.length) pool = byCwd;
  }

  return pool.slice().sort((a, b) => {
    const aLive = a.status !== "ended" ? 1 : 0;
    const bLive = b.status !== "ended" ? 1 : 0;
    if (aLive !== bLive) return bLive - aLive;
    return (b.started_at ?? 0) - (a.started_at ?? 0);
  })[0];
}
