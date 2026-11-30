import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { windowFocused, onWindowFocus } from "./windowFocus";

// Git awareness for the selected folder: status + a file's content at HEAD (for
// the diff view). Backed by the Rust `git` module.

export type GitFile = { path: string; status: string; staged: boolean };
export type GitStatus = {
  is_repo: boolean;
  /** Repo root (absolute); join with a file `path` to get an absolute path. */
  root: string;
  branch: string;
  /** Commits ahead of upstream (≈ unpushed) and behind it. */
  ahead: number;
  behind: number;
  files: GitFile[];
};

export type Commit = { hash: string; subject: string };
export type Branch = { name: string; current: boolean };
export type WorktreeInfo = {
  /** Absolute path to the worktree's working directory. */
  path: string;
  /** Branch checked out there (short name, e.g. "even/foo"); empty if detached. */
  branch: string;
  /** Short HEAD sha. */
  head: string;
  /** True for the repo's primary (main) worktree — never removable. */
  is_main: boolean;
  /** True when this worktree contains the cwd the list was queried with. */
  is_current: boolean;
};

export const gitStatus = (cwd: string) => invoke<GitStatus>("git_status", { cwd });
export const gitBranches = (cwd: string) => invoke<Branch[]>("git_branches", { cwd });
export const gitCheckout = (cwd: string, branch: string) =>
  invoke<string>("git_checkout", { cwd, branch });
export const gitFileHead = (cwd: string, path: string) =>
  invoke<string>("git_file_head", { cwd, path });
export const gitLog = (cwd: string, unpushed: boolean) =>
  invoke<Commit[]>("git_log", { cwd, unpushed });
export const gitStage = (cwd: string, path: string) => invoke<void>("git_stage", { cwd, path });
export const gitUnstage = (cwd: string, path: string) => invoke<void>("git_unstage", { cwd, path });
export const gitCommit = (cwd: string, message: string) =>
  invoke<string>("git_commit", { cwd, message });
export const gitPush = (cwd: string) => invoke<string>("git_push", { cwd });

// Worktree management (the manager UI). `create_worktree` lives inline in App;
// these back the list / delete / prune actions.
export const listWorktrees = (cwd: string) => invoke<WorktreeInfo[]>("list_worktrees", { cwd });
export const removeWorktree = (path: string) => invoke<void>("remove_worktree", { path });
export const deleteBranch = (cwd: string, branch: string) =>
  invoke<void>("delete_branch", { cwd, branch });
export const pruneWorktrees = (cwd: string) => invoke<void>("prune_worktrees", { cwd });

export function useGitStatus(cwd: string | undefined) {
  const [status, setStatus] = useState<GitStatus | null>(null);
  const refresh = useCallback(() => {
    if (!cwd) {
      setStatus(null);
      return;
    }
    void gitStatus(cwd)
      .then(setStatus)
      .catch(() => setStatus(null));
  }, [cwd]);
  useEffect(() => {
    refresh();
    // Poll slowly (spawns a git subprocess); skip while the window is
    // unfocused and catch up the moment focus returns.
    const iv = window.setInterval(() => {
      if (windowFocused()) refresh();
    }, 10000);
    const un = onWindowFocus(refresh);
    return () => {
      window.clearInterval(iv);
      un();
    };
  }, [refresh]);
  return { status, refresh };
}
