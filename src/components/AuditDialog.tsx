import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Icon, Icons, type IconKind } from "@/components/icons";
import {
  ago,
  formatAuditEntry,
  secretName,
  type AuditEntry,
  type AuditIcon,
  type AuditVerifyReport,
} from "@/lib/audit";
import { cn } from "@/lib/utils";

// One place for the whole tamper-evident ledger, instead of a cramped sidebar
// strip. The header shows the live chain-integrity verdict; the body is a
// filterable, searchable timeline where any entry expands to its full record
// (hashes, actor, decision, reason). Entries carry refs and decisions only,
// never secret values.

const ICONS: Record<AuditIcon, IconKind> = {
  key: Icons.key,
  package: Icons.download,
  agent: Icons.agents,
  deny: Icons.close,
  ledger: Icons.dot,
  mcp: Icons.mcp,
};

type CategoryKey = AuditEntry["kind"]["kind"];

const CATEGORIES: Array<{ key: CategoryKey; label: string; icon: IconKind }> = [
  { key: "secret_op", label: "Secrets", icon: Icons.key },
  { key: "install_lifecycle", label: "Packages", icon: Icons.download },
  { key: "agent_run", label: "Agents", icon: Icons.agents },
  { key: "policy_decision", label: "Policy", icon: Icons.dot },
  { key: "mcp_launch", label: "MCP", icon: Icons.mcp },
  { key: "checkpoint", label: "Checkpoints", icon: Icons.dot },
];

const CATEGORY_LABEL: Record<string, string> = Object.fromEntries(
  CATEGORIES.map((c) => [c.key, c.label]),
);

function ChainBadge({ report }: { report: AuditVerifyReport | null }) {
  if (!report) return <span className="text-[11px] text-muted-foreground">verifying…</span>;
  const ok = report.ok && !report.rollback_suspected && report.checkpoint_ok !== false;
  const label = report.rollback_suspected
    ? "Rollback suspected"
    : !report.ok
      ? `Chain broken at ${report.first_broken_seq ?? "?"}`
      : report.checkpoint_ok === false
        ? "Checkpoint invalid"
        : "Chain verified";
  return (
    <span
      title={
        ok
          ? "Every entry re-hashed and every link verified just now"
          : "The hash chain no longer verifies: an entry was edited, removed, or rolled back"
      }
      className={cn(
        "inline-flex shrink-0 items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium",
        ok ? "bg-success/15 text-success" : "bg-destructive/15 text-destructive",
      )}
    >
      <Icon icon={ok ? Icons.check : Icons.close} size={12} />
      {label}
    </span>
  );
}

function DetailRow({ label, value, mono }: { label: string; value: string; mono?: boolean }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    navigator.clipboard?.writeText(value).then(
      () => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1200);
      },
      () => {},
    );
  };
  return (
    <div className="flex items-baseline gap-2">
      <span className="w-24 shrink-0 text-[10px] uppercase tracking-wide text-muted-foreground/70">
        {label}
      </span>
      <span
        className={cn(
          "min-w-0 flex-1 break-all text-[11px] text-foreground/85",
          mono && "font-mono text-[10.5px]",
        )}
      >
        {value}
      </span>
      {mono && (
        <button
          onClick={copy}
          title="Copy"
          className="shrink-0 rounded p-0.5 text-muted-foreground/60 hover:bg-accent hover:text-foreground"
        >
          <Icon icon={copied ? Icons.check : Icons.copy} size={12} />
        </button>
      )}
    </div>
  );
}

function kindDetails(e: AuditEntry): Array<[string, string]> {
  const k = e.kind;
  switch (k.kind) {
    case "secret_op":
      return [
        ["Action", k.action],
        ["Secret", secretName(k.secret_ref)],
        ...(k.consumer ? ([["Consumer", k.consumer]] as Array<[string, string]>) : []),
        ...(k.purpose ? ([["Purpose", k.purpose]] as Array<[string, string]>) : []),
      ];
    case "policy_decision":
      return [
        ["Area", k.policy_area],
        ["Action", k.requested_action],
        ...(k.requested_resource
          ? ([["Resource", k.requested_resource]] as Array<[string, string]>)
          : []),
      ];
    case "install_lifecycle":
      return [
        ["Action", k.action],
        ...(e.package_id ? ([["Package", e.package_id]] as Array<[string, string]>) : []),
        ...(e.package_version
          ? ([["Version", e.package_version]] as Array<[string, string]>)
          : []),
      ];
    case "mcp_launch":
      return [["Server", k.server_id]];
    case "agent_run":
      return [
        ["Action", k.action],
        ["Run", k.run_id],
        ...(k.agent_id ? ([["Agent", k.agent_id]] as Array<[string, string]>) : []),
        ...(k.folder ? ([["Folder", k.folder]] as Array<[string, string]>) : []),
        ...(k.status ? ([["Status", k.status]] as Array<[string, string]>) : []),
      ];
    case "checkpoint":
      return [
        ["Count", String(k.count)],
        ["Head", k.head_hash],
      ];
    default:
      return [];
  }
}

function EntryItem({ e, now }: { e: AuditEntry; now: number }) {
  const [open, setOpen] = useState(false);
  const row = formatAuditEntry(e);
  const decision = e.decision;
  return (
    <div className="border-b border-border/40 last:border-b-0">
      <button
        onClick={() => setOpen((o) => !o)}
        className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-accent/40"
      >
        <span className="w-9 shrink-0 text-right font-mono text-[10px] text-muted-foreground/50">
          {e.seq}
        </span>
        <Icon
          icon={ICONS[row.icon]}
          size={13}
          className={cn("shrink-0", row.denied ? "text-destructive" : "text-muted-foreground")}
        />
        <span
          className={cn(
            "min-w-0 flex-1 truncate text-[12px] leading-tight",
            row.denied ? "font-medium text-destructive" : "text-foreground/90",
          )}
        >
          {row.text}
        </span>
        {decision && decision !== "allowed" && (
          <span
            className={cn(
              "shrink-0 rounded-full px-1.5 py-0.5 text-[10px] font-medium",
              decision === "denied"
                ? "bg-destructive/15 text-destructive"
                : "bg-warning/15 text-warning",
            )}
          >
            {decision === "needs_approval" ? "approval" : decision}
          </span>
        )}
        <span className="w-9 shrink-0 text-right text-[10px] text-muted-foreground/60">
          {ago(row.ts, now)}
        </span>
      </button>
      {open && (
        <div className="flex flex-col gap-1 bg-muted/30 px-3 py-2.5 pl-14">
          <DetailRow label="When" value={new Date(e.ts_unix_ms).toLocaleString()} />
          <DetailRow label="Category" value={CATEGORY_LABEL[e.kind.kind] ?? e.kind.kind} />
          {e.actor && <DetailRow label="Actor" value={e.actor} />}
          {e.component && <DetailRow label="Component" value={e.component} />}
          {decision && <DetailRow label="Decision" value={decision} />}
          {e.reason_code && <DetailRow label="Reason" value={e.reason_code} />}
          {kindDetails(e).map(([l, v]) => (
            <DetailRow key={l} label={l} value={v} />
          ))}
          <DetailRow label="Hash" value={e.entry_hash} mono />
          <DetailRow label="Prev" value={e.prev_hash} mono />
        </div>
      )}
    </div>
  );
}

function AuditBody({ installId, scopeLabel }: { installId?: string; scopeLabel?: string }) {
  const [entries, setEntries] = useState<AuditEntry[]>([]);
  const [report, setReport] = useState<AuditVerifyReport | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [query, setQuery] = useState("");
  const [cat, setCat] = useState<CategoryKey | "all">("all");
  const [deniedOnly, setDeniedOnly] = useState(false);
  // When opened from an agent, scope to that agent's install by default. The
  // user can widen to the whole machine with the scope toggle.
  const [scoped, setScoped] = useState(Boolean(installId));

  const reload = useCallback(() => {
    setNow(Date.now());
    invoke<AuditEntry[]>("even_agent_audit_tail", { limit: 500 })
      .then((t) => setEntries(t.reverse()))
      .catch(() => {});
    invoke<AuditVerifyReport>("even_agent_audit_verify")
      .then(setReport)
      .catch(() => setReport(null));
  }, []);
  useEffect(() => {
    reload();
    const t = window.setInterval(reload, 15000);
    return () => window.clearInterval(t);
  }, [reload]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return entries.filter((e) => {
      if (scoped && installId && e.install_id !== installId) return false;
      if (cat !== "all" && e.kind.kind !== cat) return false;
      if (deniedOnly && e.decision !== "denied") return false;
      if (!q) return true;
      const hay = `${e.seq} ${e.actor} ${e.component} ${e.entry_hash} ${formatAuditEntry(e).text}`;
      return hay.toLowerCase().includes(q);
    });
  }, [entries, cat, deniedOnly, query, scoped, installId]);

  const chip = (key: CategoryKey | "all", label: string, icon?: IconKind) => (
    <button
      key={key}
      onClick={() => setCat(key)}
      className={cn(
        "inline-flex items-center gap-1 rounded-full border-[length:var(--border-width)] px-2.5 py-1 text-[11px] font-medium transition-colors",
        cat === key
          ? "border-transparent bg-primary text-primary-foreground"
          : "border-border bg-transparent text-muted-foreground hover:bg-accent",
      )}
    >
      {icon && <Icon icon={icon} size={12} />}
      {label}
    </button>
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      {/* live chain-integrity verdict + optional agent scope */}
      <div className="flex items-center gap-2">
        <ChainBadge report={report} />
        <span className="text-[11px] text-muted-foreground">
          {report
            ? filtered.length === report.count
              ? `${report.count} entries`
              : `${filtered.length} of ${report.count} entries`
            : ""}
        </span>
        {installId && (
          <button
            onClick={() => setScoped((v) => !v)}
            title={scoped ? "Showing this agent only" : "Showing all activity"}
            className={cn(
              "ml-auto inline-flex items-center gap-1 rounded-full border-[length:var(--border-width)] px-2.5 py-1 text-[11px] font-medium",
              scoped
                ? "border-transparent bg-primary text-primary-foreground"
                : "border-border text-muted-foreground hover:bg-accent",
            )}
          >
            {scoped ? scopeLabel || "This agent" : "All activity"}
          </button>
        )}
      </div>

      {/* controls */}
      <div className="flex items-center gap-2">
        <div className="relative flex-1">
          <Icon
            icon={Icons.search}
            size={13}
            className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground/60"
          />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search entries, actors, hashes…"
            className="w-full rounded-md border-[length:var(--border-width)] border-border bg-background py-1.5 pr-3 pl-8 text-[12px] outline-none focus:border-primary/50"
          />
        </div>
        <button
          onClick={() => setDeniedOnly((v) => !v)}
          className={cn(
            "shrink-0 rounded-md border-[length:var(--border-width)] px-2.5 py-1.5 text-[11px] font-medium",
            deniedOnly
              ? "border-transparent bg-destructive/15 text-destructive"
              : "border-border text-muted-foreground hover:bg-accent",
          )}
        >
          Denials
        </button>
        <button
          onClick={reload}
          className="shrink-0 rounded-md border-[length:var(--border-width)] border-border px-2.5 py-1.5 text-[11px] font-medium text-muted-foreground hover:bg-accent"
        >
          Refresh
        </button>
      </div>

      <div className="flex flex-wrap gap-1.5">
        {chip("all", "All")}
        {CATEGORIES.map((c) => chip(c.key, c.label, c.icon))}
      </div>

      {/* timeline */}
      <div className="min-h-0 flex-1 overflow-y-auto rounded-md border-[length:var(--border-width)] border-border">
        {filtered.length === 0 ? (
          <p className="px-3 py-8 text-center text-[12px] text-muted-foreground/70">
            {entries.length === 0
              ? "Nothing recorded yet. Secret, package, agent, and policy activity lands here."
              : "No entries match this filter."}
          </p>
        ) : (
          filtered.map((e) => <EntryItem key={e.entry_hash} e={e} now={now} />)
        )}
      </div>

      <div className="flex items-center justify-between text-[10.5px] text-muted-foreground/60">
        <span>
          {filtered.length} of {entries.length} shown
        </span>
        <span>Hash-chained, signed checkpoints. Records refs and decisions only, never secrets.</span>
      </div>
    </div>
  );
}

export function AuditDialog({
  open,
  onOpenChange,
  installId,
  scopeLabel,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** When set, the modal opens scoped to this agent's install id. */
  installId?: string;
  /** Display name for the scoped agent (shown on the scope toggle). */
  scopeLabel?: string;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex h-[80vh] max-h-[720px] flex-col gap-3 sm:max-w-3xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Icon icon={Icons.eye} size={16} className="text-muted-foreground" />
            Audit ledger
          </DialogTitle>
          <DialogDescription>
            Tamper-evident, hash-chained record of secret, package, agent, and policy activity on
            this machine.
          </DialogDescription>
        </DialogHeader>
        {open && <AuditBody installId={installId} scopeLabel={scopeLabel} />}
      </DialogContent>
    </Dialog>
  );
}
