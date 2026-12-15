import { useCallback, useEffect, useState } from "react";
import {
  approvalGrant,
  approvalsPending,
  orgPolicySummary,
  orgWhoami,
  type ApprovalRequest,
  type ApprovalTier,
  type OrgPolicySummary,
  type WhoAmI,
} from "@/lib/agentPackages";
import { plainError } from "@/lib/plainError";

// S6: org governance — policy status + pending install approvals an admin/approver can
// sign locally. Renders nothing in plain dev (no policy + no pending requests).
function scopeLabel(s: ApprovalRequest["scope"]): string {
  if (s.kind === "package_install") return `${s.package_id}@${s.version}`;
  if (s.kind === "secret_access") return `secret ${s.secret_ref}`;
  return `capability ${s.capability}`;
}

export function EvenAgentsGovernance() {
  const [summary, setSummary] = useState<OrgPolicySummary | null>(null);
  const [policyError, setPolicyError] = useState<string | null>(null);
  const [me, setMe] = useState<WhoAmI | null>(null);
  const [pending, setPending] = useState<ApprovalRequest[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(() => {
    void orgPolicySummary()
      .then((s) => {
        setSummary(s);
        setPolicyError(null);
      })
      .catch((e) => {
        setSummary(null);
        setPolicyError(plainError(e));
      });
    void orgWhoami().then(setMe).catch(() => setMe(null));
    void approvalsPending().then(setPending).catch(() => setPending([]));
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  const canApprove = (tier: ApprovalTier) => {
    if (!me) return false;
    if (tier === "critical") return me.roles.includes("admin");
    return me.roles.includes("admin") || me.roles.includes("approver");
  };

  const approve = (id: string) => {
    if (busy) return;
    setBusy(id);
    setError(null);
    void approvalGrant(id)
      .then(() => refresh())
      .catch((e) => setError(plainError(e)))
      .finally(() => setBusy(null));
  };

  // Keep dev UI clean: show nothing unless there's a policy, an error, or pending work.
  if (!summary && !policyError && pending.length === 0) return null;

  return (
    <div className="mt-1 space-y-1 rounded border border-border/50 bg-muted/20 px-1.5 py-1">
      <div className="flex items-center gap-1.5 text-[10px]">
        <span className="font-medium text-foreground/80">Governance</span>
        {policyError ? (
          <span className="rounded-sm bg-destructive/15 px-1 text-destructive">policy invalid</span>
        ) : summary ? (
          <span
            className={
              summary.enterprise_mode
                ? "rounded-sm bg-success/15 px-1 text-success dark:text-success"
                : "rounded-sm bg-muted px-1 text-muted-foreground"
            }
          >
            {summary.enterprise_mode ? "enterprise" : "advisory"} · {summary.org_id} v{summary.policy_version}
          </span>
        ) : (
          <span className="text-muted-foreground/60">no org policy (dev)</span>
        )}
        {me && me.roles.length > 0 && (
          <span className="ml-auto text-muted-foreground/60">you: {me.roles.join(", ")}</span>
        )}
      </div>

      {policyError && <p className="text-[10px] text-destructive">{policyError}</p>}

      {summary && (
        <p className="text-[9.5px] text-muted-foreground/60">
          {summary.catalog_count} cataloged · {summary.role_count} role
          {summary.role_count === 1 ? "" : "s"} · {summary.revoked_count} revoked
        </p>
      )}

      {pending.length > 0 && (
        // Signing an approval is the user's alone, like every other one.
        <div className="space-y-0.5" data-even-private="org-approval">
          <p className="text-[9.5px] font-medium text-muted-foreground/70">
            Pending approvals ({pending.length})
          </p>
          {pending.map((r) => {
            const allowed = canApprove(r.tier);
            return (
              <div key={r.request_id} className="flex items-center gap-1.5 text-[10px]">
                <span className="min-w-0 flex-1 truncate text-foreground/85" title={r.reason}>
                  {scopeLabel(r.scope)}
                  <span className="ml-1 text-muted-foreground/60">({r.tier})</span>
                </span>
                <button
                  onClick={() => approve(r.request_id)}
                  disabled={!allowed || busy === r.request_id}
                  title={allowed ? "Sign an approval grant" : "Your key lacks an approving role"}
                  className="shrink-0 rounded bg-primary/15 px-1.5 py-0.5 text-[9.5px] font-medium text-foreground hover:bg-primary/25 disabled:opacity-40"
                >
                  {busy === r.request_id ? "…" : "Approve"}
                </button>
              </div>
            );
          })}
        </div>
      )}

      {error && <p className="text-[10px] text-destructive">{error}</p>}
    </div>
  );
}
