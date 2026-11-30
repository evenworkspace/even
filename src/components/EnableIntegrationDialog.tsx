import { useEffect, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { AgentChecks } from "@/components/AddMcpDialog";
import { IntegrationLogo } from "@/integrations/logos";
import { useOverlay } from "@/lib/overlay";
import type { AgentInfo } from "@/lib/agents";
import { githubAccounts, githubSwitch, type CliSpec, type GhAccount, type Integration } from "@/lib/integrations";
import { IS_MAC, IS_WINDOWS } from "@/lib/shortcuts";

const inputCls =
  "h-8 rounded border border-border bg-background px-2 text-sm text-foreground outline-none focus:border-primary";

// The catalog ships a per-OS install command (macOS Homebrew, Windows winget,
// Linux apt/curl). Pick the one for this OS, falling back to the macOS/default
// `installCmd` when a platform-specific command is empty.
function installCmdForOs(cli: CliSpec): string {
  if (IS_MAC) return cli.installCmd ?? "";
  if (IS_WINDOWS) return cli.installCmdWindows || cli.installCmd || "";
  return cli.installCmdLinux || cli.installCmd || "";
}

function CodeCopy({ cmd }: { cmd: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="flex items-center gap-2 rounded border border-border bg-background px-2 py-1.5">
      <code className="min-w-0 flex-1 truncate font-mono text-[12px] text-foreground">{cmd}</code>
      <button
        onClick={() => {
          void navigator.clipboard?.writeText(cmd);
          setCopied(true);
          setTimeout(() => setCopied(false), 1400);
        }}
        className="shrink-0 rounded px-1.5 py-0.5 text-[10px] text-muted-foreground hover:text-foreground"
      >
        {copied ? "Copied" : "Copy"}
      </button>
    </div>
  );
}

// Enable an integration. Token-kind: collect auth (unless already configured).
// CLI-kind (e.g. GitHub via gh): detect the CLI, guide install/login if needed
// (the login page opens in Even's browser via the global $BROWSER shim), then let
// the user pick the account + which agents get it.
export function EnableIntegrationDialog({
  integration,
  agents,
  onClose,
  onEnable,
  onDisable,
}: {
  integration: Integration;
  agents: AgentInfo[];
  onClose: () => void;
  onEnable: (agentIds: string[], auth: Record<string, string>) => Promise<void>;
  onDisable: () => Promise<void>;
}) {
  useOverlay(true);
  const present = agents.filter((a) => a.present);
  const isCli = integration.auth.kind === "cli";
  const cli = integration.auth.cli;
  const cliInstallCmd = cli ? installCmdForOs(cli) : "";
  const needsAuth = !isCli && !integration.configured && integration.auth.fields.length > 0;
  // The gh account list/switch flow is GitHub-specific. Other CLI integrations
  // (e.g. Docker, via the local socket) just need the binary present — no token,
  // no account — so they take the "plain cli" path.
  const isCliGithub = isCli && integration.id === "github";
  const isCliPlain = isCli && integration.id !== "github";

  const [secrets, setSecrets] = useState<Record<string, string>>({});
  const [sel, setSel] = useState<Record<string, boolean>>(
    Object.fromEntries(
      (integration.agents.length
        ? present.filter((a) => integration.agents.includes(a.id))
        : present
      ).map((a) => [a.id, true])
    )
  );
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  // CLI (gh) auth state.
  const [gh, setGh] = useState<{ installed: boolean; accounts: GhAccount[] } | null>(null);
  const [acct, setAcct] = useState("");

  const loadGh = () => {
    githubAccounts()
      .then((r) => {
        setGh(r);
        const active = r.accounts.find((a) => a.active) ?? r.accounts[0];
        if (active) setAcct(active.login);
      })
      .catch((e) => setErr(String(e)));
  };
  useEffect(() => {
    if (isCliGithub) loadGh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isCliGithub]);

  const cliReady = !!gh?.installed && gh.accounts.length > 0;
  const canSubmit = isCliGithub
    ? cliReady
    : isCliPlain
      ? true // presence-detected; enabling just mounts the integration
      : !needsAuth || integration.auth.fields.every((f) => (secrets[f.key] ?? "").trim());

  const submit = async () => {
    if (!canSubmit) return;
    setBusy(true);
    setErr("");
    try {
      if (isCliGithub) {
        const active = gh?.accounts.find((a) => a.active);
        if (acct && active && acct !== active.login) await githubSwitch(acct);
        await onEnable(Object.keys(sel).filter((k) => sel[k]), {});
      } else {
        await onEnable(Object.keys(sel).filter((k) => sel[k]), needsAuth ? secrets : {});
      }
      onClose();
    } catch (e) {
      setErr(String(e));
      setBusy(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex w-[460px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <IntegrationLogo id={integration.icon} size={16} />
          <span className="text-sm font-medium text-foreground">
            {integration.enabled ? "Manage" : "Enable"} {integration.name}
          </span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex flex-col gap-3 p-4">
          <p className="text-[12px] leading-relaxed text-muted-foreground">{integration.summary}</p>

          {/* ---- CLI auth — GitHub account flow (gh only) ---- */}
          {isCliGithub && cli && (
            <>
              {gh === null && <p className="text-[12px] text-muted-foreground">Checking {cli.bin}…</p>}

              {gh && !gh.installed && (
                <div className="flex flex-col gap-2 rounded-lg border border-border bg-background/50 p-2.5">
                  <p className="text-[12px] text-foreground">{cli.bin} is not installed.</p>
                  {cliInstallCmd && <CodeCopy cmd={cliInstallCmd} />}
                  {cli.loginCmd && (
                    <>
                      <p className="text-[11px] text-muted-foreground">Then log in:</p>
                      <CodeCopy cmd={cli.loginCmd} />
                    </>
                  )}
                  <p className="text-[10px] text-muted-foreground/80">
                    {cli.installHint || "Run these in any Even terminal."}
                  </p>
                  <button onClick={loadGh} className="self-start text-[11px] text-primary hover:underline">
                    Re-check
                  </button>
                </div>
              )}

              {gh && gh.installed && gh.accounts.length === 0 && (
                <div className="flex flex-col gap-2 rounded-lg border border-border bg-background/50 p-2.5">
                  <p className="text-[12px] text-foreground">Not logged in to {cli.bin}.</p>
                  <CodeCopy cmd={cli.loginCmd || `${cli.bin} auth login`} />
                  <p className="text-[10px] text-muted-foreground/80">
                    {cli.loginHint || "Run it in any Even terminal — the page opens in Even's browser."}
                  </p>
                  <button onClick={loadGh} className="self-start text-[11px] text-primary hover:underline">
                    Re-check
                  </button>
                </div>
              )}

              {gh && gh.accounts.length > 0 && (
                <div className="flex flex-col gap-1.5">
                  <span className="text-[11px] text-muted-foreground">Account</span>
                  <div className="flex flex-col gap-1">
                    {gh.accounts.map((a) => (
                      <button
                        key={a.login}
                        onClick={() => setAcct(a.login)}
                        className={
                          "flex items-center gap-2 rounded border px-2 py-1 text-left text-[12px] " +
                          (acct === a.login
                            ? "border-primary/60 bg-primary/10 text-foreground"
                            : "border-border text-foreground/80 hover:bg-accent/40")
                        }
                      >
                        <Icon
                          icon={Icons.check}
                          size={12}
                          className={acct === a.login ? "text-primary" : "opacity-0"}
                        />
                        <span className="flex-1 font-mono">@{a.login}</span>
                        {a.active && <span className="text-[9px] text-muted-foreground">active</span>}
                      </button>
                    ))}
                  </div>
                </div>
              )}
            </>
          )}

          {/* ---- CLI auth — presence-only (e.g. Docker via the local socket) ---- */}
          {isCliPlain && cli && (
            <div className="flex flex-col gap-2 rounded-lg border border-border bg-background/50 p-2.5 text-[12px]">
              {integration.configured ? (
                <p className="flex items-center gap-2 text-foreground">
                  <span className="h-2 w-2 shrink-0 rounded-full bg-success" />
                  {cli.bin} is installed.
                </p>
              ) : (
                <>
                  <p className="text-foreground">{cli.bin} is not installed.</p>
                  {cliInstallCmd && <CodeCopy cmd={cliInstallCmd} />}
                  <p className="text-[10px] text-muted-foreground/80">
                    {cli.installHint || "Run it in any Even terminal."}
                  </p>
                </>
              )}
              {cli.loginHint && (
                <p className="text-[10px] text-muted-foreground/80">{cli.loginHint}</p>
              )}
            </div>
          )}

          {/* ---- token auth ---- */}
          {needsAuth &&
            integration.auth.fields.map((f) => (
              <label key={f.key} className="flex flex-col gap-1 text-[11px] text-muted-foreground">
                {f.label}
                <input
                  type="password"
                  autoComplete="off"
                  value={secrets[f.key] ?? ""}
                  onChange={(e) => setSecrets((s) => ({ ...s, [f.key]: e.target.value }))}
                  placeholder={f.key}
                  spellCheck={false}
                  className={inputCls}
                />
                {f.help && <span className="text-[10px] text-muted-foreground/80">{f.help}</span>}
              </label>
            ))}
          {!isCli && !needsAuth && integration.auth.fields.length > 0 && (
            <p className="text-[11px] text-muted-foreground">Already authenticated.</p>
          )}

          {(!isCli || isCliPlain || cliReady) && (
            <div className="flex flex-col gap-1.5">
              <span className="text-[11px] text-muted-foreground">Add to</span>
              <AgentChecks
                agents={agents}
                selected={sel}
                onToggle={(id) => setSel((s) => ({ ...s, [id]: !s[id] }))}
              />
            </div>
          )}
          {err && <p className="text-[11px] leading-relaxed text-destructive">{err}</p>}
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          {integration.enabled && (
            <Button
              variant="ghost"
              size="sm"
              className="mr-auto text-destructive hover:text-destructive"
              disabled={busy}
              onClick={async () => {
                setBusy(true);
                setErr("");
                try {
                  await onDisable();
                  onClose();
                } catch (e) {
                  setErr(String(e));
                  setBusy(false);
                }
              }}
            >
              Disable
            </Button>
          )}
          <Button variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <Button size="sm" onClick={submit} disabled={busy || !canSubmit}>
            {busy ? "Saving…" : integration.enabled ? "Apply" : "Enable"}
          </Button>
        </div>
      </div>
    </div>
  );
}
