import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { explainCommand } from "@/lib/explainCommand";
import { groupGates, useGates, type Gate } from "@/lib/gates";
import { useOverlay } from "@/lib/overlay";

/** How long "Approve all" waits after the list changed under the pointer. */
const SETTLE_MS = 700;

/** Several requests of one agent on one card: answer each, or all of them. */
function GroupCard({ gates, decide }: { gates: Gate[]; decide: (id: string, approved: boolean, reason?: string) => void }) {
  // A request that comes in as you click must not be approved unseen.
  const [settled, setSettled] = useState(false);
  const newest = gates[gates.length - 1].gateId;
  useEffect(() => {
    setSettled(false);
    const t = window.setTimeout(() => setSettled(true), SETTLE_MS);
    return () => window.clearTimeout(t);
  }, [newest]);
  const all = (approved: boolean) => gates.forEach((g) => decide(g.gateId, approved, approved ? "Approved in Even" : "Denied in Even"));
  return (
    <div
      data-even-private="gate"
      className="flex shrink-0 flex-col overflow-hidden rounded-lg border border-border bg-popover shadow-lg duration-200 animate-in fade-in-0 slide-in-from-bottom-2"
    >
      <div className="flex items-center gap-2 border-b border-border px-3 py-2">
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warning" />
        <span className="text-[13px] font-medium text-foreground">{gates.length} actions need your approval</span>
        <span className="ml-auto min-w-0 truncate text-[11px] text-muted-foreground">{gates[0].identity}</span>
      </div>
      <ul className="max-h-[50vh] divide-y divide-border overflow-auto">
        {gates.map((g) => {
          const ex = explainCommand(g.tool, g.command);
          return (
            <li key={g.gateId} className="flex flex-col gap-1.5 p-3">
              <p className="text-[13px] leading-snug text-foreground">{g.description?.trim() || ex.summary}</p>
              {ex.risks.length > 0 && (
                <div className="flex flex-wrap gap-1">
                  {ex.risks.map((r) => (
                    <span key={r} className="rounded-full bg-warning/15 px-2 py-0.5 text-[10px] font-medium text-warning">
                      {r}
                    </span>
                  ))}
                </div>
              )}
              <pre className="max-h-20 overflow-auto whitespace-pre-wrap break-all rounded-md border border-border bg-muted/40 p-2 font-mono text-[11px] leading-relaxed text-foreground/90">
                {g.command}
              </pre>
              <div className="flex items-center gap-2">
                <p className="min-w-0 flex-1 truncate text-[10px] text-muted-foreground" title={g.cwd}>
                  {g.cwd ? `in ${g.cwd}` : ""}
                </p>
                <Button variant="ghost" size="sm" className="h-6 px-2 text-xs" onClick={() => decide(g.gateId, false, "Denied in Even")}>
                  Deny
                </Button>
                <Button variant="outline" size="sm" className="h-6 px-2 text-xs" onClick={() => decide(g.gateId, true, "Approved in Even")}>
                  Approve
                </Button>
              </div>
            </li>
          );
        })}
      </ul>
      <div className="flex justify-end gap-2 border-t border-border px-3 py-2">
        <Button variant="ghost" size="sm" onClick={() => all(false)}>
          Deny all
        </Button>
        <Button size="sm" disabled={!settled} onClick={() => all(true)}>
          Approve all {gates.length}
        </Button>
      </div>
    </div>
  );
}

/** Approval cards: risky agent actions paused for one-click approve/deny.
 *  Shown in the main window and in the assistant's own window; a decision in
 *  either takes the card away in both. */
export function GateCards() {
  const { gates, decide: decideGate } = useGates();
  // The cards float over the native webviews, which are real OS layers:
  // registered as an overlay so a covered webview hides (freeze-frames)
  // instead of painting on top of them.
  const gatesRef = useRef<HTMLDivElement | null>(null);
  useOverlay(gates.length > 0, gatesRef);
  if (!gates.length) return null;
  return (
    <div ref={gatesRef} className="fixed bottom-4 right-4 z-50 flex max-h-[calc(100vh-5rem)] w-96 max-w-[90vw] flex-col gap-2 overflow-y-auto">
      {groupGates(gates).map((group) => {
        const g = group[0];
        if (group.length > 1) return <GroupCard key={g.gateId} gates={group} decide={decideGate} />;
        const ex = explainCommand(g.tool, g.command);
        // The agent's own summary reads best; the local explainer is the
        // fallback. Risk labels are ALWAYS ours, never the agent's.
        const ungranted = g.kind === "ungranted";
        // A tainted capability crossing: the agent read untrusted content
        // earlier this session and now wants to make a write its own
        // manifest blocks after such a read. Approval is for this one call.
        const crossing = g.kind === "crossing";
        // A helper wants something outside its declared permissions
        // (scope), or Even to send a stored key to a new host (secret).
        // Both offer "allow once" or a lasting widen.
        const scope = g.kind === "scope";
        const secret = g.kind === "secret";
        // Assistant Vault: a card payment (approve once, never "always")
        // or saved personal details on a new site.
        const card = g.kind === "card" || g.kind === "card-desk";
        // A payment frame Even does not know, or a guided fill: yes or no,
        // this once, at this computer.
        const desk = g.kind === "card-desk";
        const guided = desk && g.command.startsWith("Fill a card with your help");
        // even_totp_save is a one-off "save this key?" question: no "always".
        // Codes and passwords: allowed for the rest of this run, no "always".
        const vault = g.kind === "vault";
        const forRun = vault && (g.tool === "even_login_fill" || g.tool === "even_totp_fill");
        const vaultFill = vault && g.tool === "even_identity_fill";
        const headline =
          g.description?.trim() ||
          (ungranted
            ? `Wants to use ${g.tool.replace(/^mcp__/, "").replace(/__/g, " · ")}, which is outside its granted capabilities.`
            : crossing
              ? `Wants to run ${g.tool} after reading untrusted content this session.`
              : ex.summary);
        return (
        <div
          key={g.gateId}
          // Agents driving Even's own UI must never answer an approval.
          data-even-private="gate"
          className="shrink-0 overflow-hidden rounded-lg border border-border bg-popover shadow-lg duration-200 animate-in fade-in-0 slide-in-from-bottom-2"
        >
          <div className="flex items-center gap-2 border-b border-border px-3 py-2">
            <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warning" />
            <span className="text-[13px] font-medium text-foreground">
              {guided
                ? "Help Even fill a card?"
                : desk
                ? "Unknown payment provider"
                : card
                ? "Approve a card payment"
                : vaultFill
                ? "Fill your saved details?"
                : g.tool === "even_login_fill" && vault
                ? "Sign in with your saved password?"
                : g.tool === "even_totp_fill" && vault
                ? "Fill your one-time code?"
                : vault
                ? "Save a two-step key?"
                : ungranted
                ? "Agent wants a new tool"
                : crossing
                  ? "Agent wants to act on untrusted input"
                  : scope
                    ? "Agent wants more access"
                    : secret
                      ? "Agent wants to use a saved key"
                      : "Agent needs your approval"}
            </span>
            <span className="ml-auto min-w-0 truncate text-[11px] text-muted-foreground">
              {g.identity}
            </span>
          </div>
          <div className="flex flex-col gap-2 p-3">
            <p className="text-[13px] leading-snug text-foreground">{headline}</p>
            {(card || vault) && (
              // What Even itself says is being asked, one fact per line.
              <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-md border border-border bg-muted/40 p-2 font-sans text-[12px] leading-relaxed text-foreground">
                {g.command}
              </pre>
            )}
            {!card && !vault && ex.steps.length > 1 && (
              <ol className="flex list-decimal flex-col gap-0.5 pl-5 text-[11px] leading-relaxed text-muted-foreground">
                {ex.steps.map((s, i) => (
                  <li key={i}>{s}</li>
                ))}
              </ol>
            )}
            {!card && !vault && ex.risks.length > 0 && (
              <div className="flex flex-wrap gap-1">
                {ex.risks.map((r) => (
                  <span
                    key={r}
                    className="rounded-full bg-warning/15 px-2 py-0.5 text-[10px] font-medium text-warning"
                  >
                    {r}
                  </span>
                ))}
              </div>
            )}
            <details hidden={card || vault}>
              <summary className="cursor-pointer select-none text-[11px] text-muted-foreground hover:text-foreground">
                Exact command
              </summary>
              <pre className="mt-1 max-h-28 overflow-auto whitespace-pre-wrap break-all rounded-md border border-border bg-muted/40 p-2 font-mono text-[11px] leading-relaxed text-foreground/90">
                {g.command}
              </pre>
            </details>
            {g.cwd && (
              <p className="truncate text-[10px] text-muted-foreground" title={g.cwd}>
                in {g.cwd}
              </p>
            )}
          </div>
          <div className="flex justify-end gap-2 border-t border-border px-3 py-2">
            <Button
              variant="ghost"
              size="sm"
              onClick={() => decideGate(g.gateId, false, "Denied in Even")}
              data-even-ui="gate-deny"
            >
              Deny
            </Button>
            {desk ? (
              <Button size="sm" onClick={() => decideGate(g.gateId, true, "Approved once in Even")}>
                {guided ? "Start" : "Approve once"}
              </Button>
            ) : card ? (
              <>
                <Button
                  variant="outline"
                  size="sm"
                  title="Even fills this card for this agent on this site up to 3 times in 15 minutes without asking again, each time for an amount the agent gives up to this one. The site decides what it charges. Stop it any time in Settings > Vault > Activity."
                  onClick={() => decideGate(g.gateId, true, "Allowed for 15 minutes in Even", "session")}
                >
                  Allow 15 min
                </Button>
                <Button size="sm" onClick={() => decideGate(g.gateId, true, "Approved in Even")} data-even-ui="gate-approve-card">
                  Approve and fill
                </Button>
              </>
            ) : forRun ? (
              <Button size="sm" onClick={() => decideGate(g.gateId, true, "Allowed for this run in Even")}>
                Allow for this run
              </Button>
            ) : vaultFill ? (
              <>
                <Button variant="outline" size="sm" onClick={() => decideGate(g.gateId, true, "Allowed once in Even")}>
                  Allow once
                </Button>
                <Button size="sm" onClick={() => decideGate(g.gateId, true, "Always allowed on this site", "always")}>
                  Always on this site
                </Button>
              </>
            ) : scope || secret ? (
              <>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => decideGate(g.gateId, true, "Allowed once in Even")}
                >
                  Allow once
                </Button>
                <Button
                  size="sm"
                  onClick={() =>
                    decideGate(
                      g.gateId,
                      true,
                      scope ? "Access widened in Even" : "Always allowed in Even",
                      "always"
                    )
                  }
                >
                  {scope ? "Widen access" : "Always allow"}
                </Button>
              </>
            ) : g.kind === "ungranted" ? (
              <>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => decideGate(g.gateId, true, "Allowed once in Even")}
                >
                  Allow once
                </Button>
                <Button
                  size="sm"
                  onClick={() => decideGate(g.gateId, true, "Always allowed in Even", "always")}
                >
                  Always allow
                </Button>
              </>
            ) : (
              <Button size="sm" onClick={() => decideGate(g.gateId, true)}>
                Approve
              </Button>
            )}
          </div>
        </div>
        );
      })}
    </div>
  );
}
