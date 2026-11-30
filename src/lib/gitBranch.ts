import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// Branch names for terminal tab titles: per-cwd cache + a slow poll while a
// consumer is mounted, so a checkout in the terminal shows up in its tab
// within a few seconds without hammering git. "" = not a repo (title falls
// back to the session/status label).
const cache = new Map<string, string>();

export function useGitBranch(cwd?: string): string {
  const [branch, setBranch] = useState(cwd ? (cache.get(cwd) ?? "") : "");
  useEffect(() => {
    if (!cwd) {
      setBranch("");
      return;
    }
    let alive = true;
    setBranch(cache.get(cwd) ?? "");
    const load = () => {
      void invoke<string>("git_branch", { cwd })
        .then((b) => {
          cache.set(cwd, b);
          if (alive) setBranch(b);
        })
        .catch(() => {});
    };
    load();
    const iv = window.setInterval(load, 8000);
    return () => {
      alive = false;
      window.clearInterval(iv);
    };
  }, [cwd]);
  return branch;
}
