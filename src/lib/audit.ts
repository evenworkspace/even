// The audit timeline's pure logic: ledger entry types (mirroring the Rust
// LedgerEntry) and the mapping from an entry to a plain-English row. Kept free
// of React so it is unit-testable; AuditTimeline.tsx renders what this returns.
// Entries never contain secret values, so neither can any formatted line.

export type AuditKind =
  | { kind: "secret_op"; action: string; secret_ref: string; consumer?: string; purpose?: string }
  | {
      kind: "policy_decision";
      policy_area: string;
      requested_action: string;
      requested_resource?: string;
    }
  | { kind: "install_lifecycle"; action: string }
  | { kind: "mcp_launch"; server_id: string }
  | {
      kind: "agent_run";
      action: string;
      run_id: string;
      agent_id?: string;
      folder?: string;
      status?: string;
    }
  | { kind: "remote_approval"; gate_id: string; tool: string; device_label: string }
  | { kind: "remote_prompt"; run_id: string; agent_id: string; device_label: string; chars: number }
  | { kind: "remote_kill"; targets: string[]; device_label: string }
  | { kind: "remote_launch"; agent_id: string; folder: string; device_label: string; chars: number }
  | { kind: "remote_chat"; target: string; device_label: string; chars: number }
  | { kind: "memory_read"; mode: string; rows: number }
  | { kind: "vault_op"; action: string; item: string; site?: string; amount?: string; detail?: string }
  | { kind: "checkpoint"; head_hash: string; count: number };

export interface AuditEntry {
  seq: number;
  ts_unix_ms: number;
  prev_hash: string;
  entry_hash: string;
  component: string;
  actor: string;
  install_id?: string | null;
  package_id?: string;
  package_version?: string;
  decision?: "allowed" | "denied" | "needs_approval" | "error";
  reason_code?: string;
  kind: AuditKind;
}

export interface AuditVerifyReport {
  ok: boolean;
  count: number;
  first_broken_seq?: number | null;
  truncated_tail: boolean;
  checkpoint_ok?: boolean | null;
  rollback_suspected: boolean;
}

/** Icon class for a row; AuditDialog maps these onto the shared icon set. */
export type AuditIcon = "key" | "package" | "agent" | "deny" | "ledger" | "mcp";

export interface AuditRow {
  icon: AuditIcon;
  text: string;
  /** Denials render emphasized (the tamper/policy story of the timeline). */
  denied: boolean;
  ts: number;
  hash: string;
}

/** "even-secret://local-keychain/stripe" -> "stripe"; bare names pass through. */
export function secretName(ref: string): string {
  const m = ref.match(/^even-secret:\/\/[^/]+\/(.+?)(#.*)?$/);
  return m ? m[1] : ref;
}

/** Relative time: "now", "4m", "2h", "3d". */
export function ago(ms: number, now: number): string {
  const s = Math.floor((now - ms) / 1000);
  if (s < 60) return "now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  return `${Math.floor(h / 24)}d`;
}

const last = (p: string) => p.split("/").filter(Boolean).pop() ?? p;

/** One plain-English line per ledger entry. */
const VAULT_DID: Record<string, string> = { refuse: "refused", unlock: "unlocked", lock: "locked", list: "listed", add: "added", remove: "removed", "key-add": "added", hosts: "sites changed", fill: "filled", approve: "approved", deny: "denied", expire: "expired", edit: "edited", reveal: "shown", limits: "limits changed", grant: "allowed for a while", "grant-use": "used with that permission", revoke: "permission ended" };

export function formatAuditEntry(e: AuditEntry): AuditRow {
  const denied = e.decision === "denied";
  let icon: AuditIcon = "ledger";
  let text = "";
  const k = e.kind;
  switch (k.kind) {
    case "secret_op": {
      icon = "key";
      const name = secretName(k.secret_ref);
      const verb =
        k.action === "store"
          ? "saved"
          : k.action === "delete"
            ? "deleted"
            : k.action === "resolve" || k.action === "materialize"
              ? "used"
              : k.action;
      text = denied ? `Denied: key ${name} (${verb})` : `Key ${verb} for ${name}`;
      if (!denied && k.consumer) text += ` by ${k.consumer}`;
      break;
    }
    case "install_lifecycle": {
      icon = "package";
      const pkg = e.package_id ?? "package";
      const ver = e.package_version ? ` ${e.package_version}` : "";
      const verb =
        k.action === "install" ? "installed" : k.action === "remove" ? "uninstalled" : k.action + "d";
      text = `Package ${pkg}${ver} ${verb}`;
      break;
    }
    case "agent_run": {
      icon = "agent";
      const who = k.agent_id ?? k.run_id;
      if (k.action === "secret_used") {
        // The log keeps the host and the key's name in these two.
        text = `Key ${k.status ?? ""} used with ${k.folder ?? "a site"} by ${who.replace(/^chat:/, "")}`;
      } else if (k.action === "invoke" || k.action === "delegate") {
        text = `Agent ${k.run_id.replace(/^chat:/, "")} given a task${k.agent_id ? ` by ${k.agent_id}` : ""}${k.status ? ` (${k.status})` : ""}`;
      } else if (k.action === "scope_refused_bypass") {
        text = `Bypass refused for ${who}${k.folder ? `: it is limited to ${last(k.folder)}` : ""}`;
      } else if (k.action === "run_end") {
        text = `Agent run ${k.run_id} ${k.status ?? "ended"}`;
      } else {
        const where = k.folder ? ` in ${last(k.folder)}` : "";
        text = `Agent ${who} ${k.action === "resume" ? "resumed" : "launched"}${where}`;
      }
      break;
    }
    case "policy_decision": {
      icon = denied ? "deny" : "ledger";
      const what = k.requested_resource ?? e.package_id ?? k.requested_action;
      text = denied
        ? `Denied: ${what} (${k.policy_area} policy)`
        : `Policy ${e.decision ?? "decision"}: ${what} (${k.policy_area})`;
      break;
    }
    case "mcp_launch": {
      icon = "mcp";
      text = `MCP server ${k.server_id} launched`;
      break;
    }
    case "remote_approval":
      text = `${k.tool} ${denied ? "denied" : "approved"} from ${k.device_label}`;
      break;
    case "remote_prompt":
    case "remote_chat":
      text = `Message to ${k.kind === "remote_chat" ? k.target : k.agent_id} from ${k.device_label}`;
      break;
    case "remote_kill":
      text = `${k.targets.join(", ")} stopped from ${k.device_label}`;
      break;
    case "remote_launch":
      icon = "agent";
      text = `Agent ${k.agent_id} launched in ${k.folder} from ${k.device_label}`;
      break;
    case "memory_read":
      text = k.mode === "write" ? "Memory written" : `Memory read (${k.mode}), ${k.rows} found`;
      if (denied) text = `Denied: memory ${k.mode}`;
      break;
    case "vault_op": {
      icon = denied ? "deny" : "key";
      const did = VAULT_DID[k.action] ?? k.action;
      text = `Vault: ${k.item} ${did}${k.amount ? `, ${k.amount}` : ""}${k.site ? ` on ${k.site.replace(/^https?:\/\//, "")}` : ""}`;
      break;
    }
    case "checkpoint": {
      icon = "ledger";
      text = `Ledger checkpoint signed at entry ${k.count}`;
      break;
    }
  }
  // A kind this version does not know is still named: an empty line hides it.
  if (!text) text = (k as { kind: string }).kind.replace(/_/g, " ");
  if (e.reason_code && denied) text += `: ${e.reason_code}`;
  return { icon, text, denied, ts: e.ts_unix_ms, hash: e.entry_hash };
}
