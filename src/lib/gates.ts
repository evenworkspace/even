import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

// Approval gates: the PreToolUse hook (via the bridge) registers a pending gate
// and emits "even-gate"; the UI shows an approve/deny card and calls gate_decide.
export type Gate = {
  gateId: string;
  runId: string;
  identity: string;
  tool: string;
  command: string;
  /** The agent's own plain-English summary of the command (may be empty). */
  description?: string;
  /** Directory the command would run in (may be empty). */
  cwd?: string;
  /**
   * "risky" (destructive-by-name, classic one-time approve/deny), "ungranted"
   * (a packaged agent wants an MCP tool outside its declared capabilities — the
   * card also offers "Always allow", which persists the grant), or "crossing"
   * (the agent read untrusted content this session and now wants a write its
   * manifest blocks after such a read — approve/deny only, never "always",
   * because the approval covers exactly one call and does not clear the taint).
   */
  kind?: string;
};

export type GateScope = "once" | "session" | "always";

export const gateDecide = (gateId: string, approved: boolean, reason: string, scope: GateScope = "once") =>
  invoke<void>("gate_decide", { gateId, approved, reason, scope });

export function useGates() {
  const [gates, setGates] = useState<Gate[]>([]);

  useEffect(() => {
    let un: UnlistenFn | undefined;
    let unDecided: UnlistenFn | undefined;
    let alive = true;
    listen<Gate>("even-gate", (e) => setGates((g) => [...g, e.payload])).then((f) =>
      alive ? (un = f) : f()
    );
    // A gate can be decided from elsewhere (a paired phone via the Agent
    // Pager, or another surface); drop its local card, the decision is final.
    listen<{ gateId: string }>("even-gate-decided", (e) =>
      setGates((g) => g.filter((x) => x.gateId !== e.payload.gateId))
    ).then((f) => (alive ? (unDecided = f) : f()));
    return () => {
      alive = false;
      un?.();
      unDecided?.();
    };
  }, []);

  const decide = (gateId: string, approved: boolean, reason = "", scope: GateScope = "once") => {
    void gateDecide(gateId, approved, reason, scope).catch(() => {});
    setGates((g) => g.filter((x) => x.gateId !== gateId));
  };

  return { gates, decide };
}
