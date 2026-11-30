import { useEffect, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useOverlay } from "@/lib/overlay";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { cn } from "@/lib/utils";
import {
  dockerInspect,
  dockerRecreate,
  firstPublishedPort,
  httpsUrlFor,
  stacksHttpsStatus,
  type Container,
  type Inspect,
  type StacksHttps,
} from "@/integrations/docker/useDocker";

// Env vars that belong to the image itself, not the service config: hide them
// from the editor and don't re-pass them on recreate (the image sets them).
const ENV_DENY = new Set(["PATH", "HOSTNAME", "HOME", "TERM", "container"]);
// Env keys whose value is a credential, surfaced under "Sign in".
const CRED_RE = /(PASSWORD|PASSWD|SECRET|TOKEN|API_?KEY|USER(NAME)?|ROOT_PASSWORD)/i;

const splitEnv = (e: string): [string, string] => {
  const i = e.indexOf("=");
  return i < 0 ? [e, ""] : [e.slice(0, i), e.slice(i + 1)];
};

async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    /* clipboard blocked; ignore */
  }
}

function CopyRow({ label, value, mono = true }: { label: string; value: string; mono?: boolean }) {
  const [done, setDone] = useState(false);
  return (
    <div className="flex items-center gap-2 text-[12px]">
      <span className="w-20 shrink-0 text-muted-foreground">{label}</span>
      <span className={cn("min-w-0 flex-1 truncate text-foreground/90", mono && "font-mono text-[11.5px]")}>
        {value}
      </span>
      <button
        title="Copy"
        onClick={() => {
          copy(value);
          setDone(true);
          setTimeout(() => setDone(false), 1200);
        }}
        className="shrink-0 rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
      >
        <Icon icon={done ? Icons.check : Icons.copy} size={12} />
      </button>
    </div>
  );
}

// Per-service details: how to reach it (web URL or connection string), its
// default sign-in, and an editable view of its environment.
export function ServiceInfoDialog({
  container,
  onClose,
  onChanged,
}: {
  container: Container;
  onClose: () => void;
  onChanged: () => void;
}) {
  useOverlay(true);
  const [info, setInfo] = useState<Inspect | null>(null);
  const [err, setErr] = useState("");
  const [rows, setRows] = useState<{ key: string; value: string }[]>([]);
  const [busy, setBusy] = useState(false);
  const [applied, setApplied] = useState(false);
  const [https, setHttps] = useState<StacksHttps | null>(null);

  useEffect(() => {
    stacksHttpsStatus().then(setHttps).catch(() => setHttps(null));
  }, []);

  useEffect(() => {
    dockerInspect(container.id)
      .then((d) => {
        setInfo(d);
        // Edit only the env the template declares (the real service config), not
        // the image's internal vars. Show each key's live value from the running
        // container, falling back to the template default.
        const live = new Map((d.env ?? []).map(splitEnv));
        setRows(
          (d.tplEnv ?? [])
            .map(splitEnv)
            .filter(([k]) => k && !ENV_DENY.has(k))
            .map(([key, def]) => ({ key, value: live.get(key) ?? def }))
        );
      })
      .catch((e) => setErr(String(e)));
  }, [container.id]);

  const port = firstPublishedPort(container.ports);
  const isWeb = info?.kind === "web" || !!info?.ui;
  const httpsUrl = isWeb ? httpsUrlFor(container.name, https) : null;
  const directUrl = info?.ui || (port ? `http://localhost:${port}` : null);
  // Prefer the trusted HTTPS URL when the proxy is up; fall back to plain http.
  const webUrl = httpsUrl || directUrl;

  // Credentials: curated defaults from the template, else scanned from env.
  const creds: { label: string; value: string }[] = [];
  if (info?.auth?.user) creds.push({ label: "User", value: info.auth.user });
  if (info?.auth?.password) creds.push({ label: "Password", value: info.auth.password });
  if (creds.length === 0) {
    for (const r of rows) if (CRED_RE.test(r.key) && r.value) creds.push({ label: r.key, value: r.value });
  }

  const apply = async () => {
    setBusy(true);
    setErr("");
    try {
      const env = rows.filter((r) => r.key.trim()).map((r) => `${r.key}=${r.value}`);
      await dockerRecreate(container.id, env);
      setApplied(true);
      onChanged();
      setTimeout(onClose, 700);
    } catch (e) {
      setErr(String(e));
      setBusy(false);
    }
  };

  const dirty = info?.env != null; // env editable once loaded

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[82vh] w-[480px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-4 py-3">
          <span
            className={cn(
              "h-2 w-2 shrink-0 rounded-full",
              container.state === "running" ? "bg-success" : "bg-muted-foreground/40"
            )}
          />
          <div className="min-w-0 flex-1">
            <div className="truncate text-sm font-semibold">{info?.tplName || container.name}</div>
            <div className="truncate text-[11px] text-muted-foreground">{container.image}</div>
          </div>
          <button onClick={onClose} className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground">
            <Icon icon={Icons.close} size={15} />
          </button>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3">
          {err && <div className="mb-2 text-[11px] text-destructive">{err}</div>}

          {/* Access */}
          <div className="mb-4">
            <div className="mb-1.5 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground/70">
              Access
            </div>
            {isWeb && webUrl ? (
              <>
                <div className="flex items-center gap-2">
                  <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-foreground/90">{webUrl}</span>
                  <Button
                    size="sm"
                    className="h-7 px-2.5 text-[11px]"
                    onClick={() => {
                      openInEvenBrowser(webUrl);
                      onClose();
                    }}
                  >
                    Open
                  </Button>
                </div>
                {httpsUrl && !https?.trusted && (
                  <div className="mt-1 text-[11px] text-warning/90">
                    Trusted HTTPS. Install the certificate once from the Even Stacks header so the browser stops warning.
                  </div>
                )}
                {httpsUrl && directUrl && (
                  <div className="mt-1 text-[11px] text-muted-foreground">
                    Direct: <span className="font-mono">{directUrl}</span>
                  </div>
                )}
              </>
            ) : info?.connect ? (
              <CopyRow label="Connect" value={info.connect} />
            ) : port ? (
              <CopyRow label="Endpoint" value={`localhost:${port}`} />
            ) : (
              <div className="text-[12px] text-muted-foreground">No published port.</div>
            )}
            {!isWeb && (info?.connect || port) && (
              <div className="mt-1 text-[11px] text-muted-foreground">
                This is not a web app. Connect to it with a client, not the browser.
              </div>
            )}
          </div>

          {/* Sign in */}
          {(creds.length > 0 || info?.auth?.note) && (
            <div className="mb-4">
              <div className="mb-1.5 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground/70">
                Sign in
              </div>
              <div className="flex flex-col gap-1">
                {creds.map((c, i) => (
                  <CopyRow key={i} label={c.label} value={c.value} />
                ))}
              </div>
              {info?.auth?.note && (
                <div className="mt-1.5 text-[11px] leading-relaxed text-muted-foreground">{info.auth.note}</div>
              )}
            </div>
          )}

          {/* Environment editor */}
          <div className="mb-2">
            <div className="mb-1.5 flex items-center gap-2">
              <span className="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground/70">
                Environment
              </span>
              {rows.length > 0 && (
                <span className="text-[10px] text-muted-foreground/60">edit a value, then Apply</span>
              )}
            </div>
            {rows.length === 0 ? (
              <div className="text-[12px] text-muted-foreground">No configurable environment variables.</div>
            ) : (
              <div className="flex flex-col gap-1.5">
                {rows.map((r, i) => (
                  <div key={r.key} className="flex items-center gap-2">
                    <span className="w-1/3 shrink-0 truncate font-mono text-[10.5px] text-muted-foreground" title={r.key}>
                      {r.key}
                    </span>
                    <input
                      value={r.value}
                      spellCheck={false}
                      onChange={(e) =>
                        setRows((rs) => rs.map((x, j) => (j === i ? { ...x, value: e.target.value } : x)))
                      }
                      className="h-7 min-w-0 flex-1 rounded border border-border bg-background px-2 font-mono text-[11px] outline-none focus:border-primary"
                    />
                  </div>
                ))}
              </div>
            )}
          </div>

          {info?.agent && (
            <details className="mt-3">
              <summary className="cursor-pointer text-[10px] font-semibold uppercase tracking-wide text-muted-foreground/70">
                For agents
              </summary>
              <p className="mt-1.5 text-[11px] leading-relaxed text-muted-foreground">{info.agent}</p>
            </details>
          )}
        </div>

        <div className="flex items-center justify-between gap-2 border-t border-border px-4 py-2.5">
          <span className="text-[10.5px] text-muted-foreground">
            Applying recreates the container. Data in volumes is kept.
          </span>
          <Button size="sm" onClick={apply} disabled={busy || !dirty || rows.length === 0}>
            {applied ? "Applied" : busy ? "Applying…" : "Apply"}
          </Button>
        </div>
      </div>
    </div>
  );
}
