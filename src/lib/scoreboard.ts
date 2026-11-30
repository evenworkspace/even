import { invoke } from "@tauri-apps/api/core";
import type { RunOutcome } from "./scoreboardCore";

/**
 * All per-run outcome records, newest first (backend dedups, backfills once
 * from the audit ledger, and lazily upgrades committed runs to merged).
 */
export const scoreboardRuns = () => invoke<RunOutcome[]>("scoreboard_runs");
