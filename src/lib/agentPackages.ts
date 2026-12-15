import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// Even Agents: curated, signed packages of official components (MCPs/skills/stacks)
// with declared capabilities, brokered secrets, and policy/audit. This wraps the
// backend even_agent_* commands. Field names are snake_case to match the Rust DTOs
// (Tauri does not camelCase struct fields; it does map camelCase *param* keys).

export type InstallState =
  | "requested"
  | "lock_acquired"
  | "verified"
  | "policy_checked"
  | "components_cached"
  | "staged"
  | "registered"
  | "workspace_created"
  | "active"
  | "completed"
  | "failed"
  | "removed"
  | "superseded";

export type ComponentKind = "skill" | "mcp" | "stack";

export type InstalledComponentRecord = {
  component_id: string;
  kind: ComponentKind;
  name: string;
  digest: string;
  agents: string[];
};

export type McpToolGrant = {
  server: string;
  method: string;
  // Dispatcher scoping (empty/absent on legacy records = tool-level grant).
  action_class?: string | null;
  resource_targets?: string[];
  data_classes?: string[];
};

export type UntrustedInputGrant = {
  untrusted_input_ref: string;
  source: string;
  blocked_capability_crossings?: string[];
  required_approval_tier?: string | null;
};

// Normalized capability grants snapshotted from the manifest at install (S4),
// grown at runtime by "Always allow" gate approvals.
export type PolicyGrants = {
  shell_level?: string | null;
  shell_allowed_binaries: string[];
  /** Exact declared commands. When present these are the ONLY shell commands granted. */
  shell_argv_patterns?: string[];
  /** Declared cwd scopes (advisory on hosts that cannot pin a command's cwd). */
  shell_cwd_scopes?: string[];
  fs_read: boolean;
  fs_write: boolean;
  /** Declared filesystem scopes; a bare `repo` is read-only, writes must be named. */
  fs_scopes?: string[];
  fs_repo_paths?: string[];
  fs_explicit_home_paths?: string[];
  mcp_tools: McpToolGrant[];
  web_domains: string[];
  declared_risk?: string | null;
  untrusted_inputs?: UntrustedInputGrant[];
  /** Read access to the user's Even Memory graph. Absent = no access at all. */
  memory?: MemoryGrant | null;
  /** requested_policy.default_tier. */
  policy_default_tier?: string | null;
  /** requested_policy.rules carried so deny tiers reach the compiler. */
  policy_rules?: PolicyRuleGrant[];
};

export type PolicyMatchGrant = {
  action?: string | null;
  target?: string | null;
  component_id?: string | null;
  repo?: string | null;
  branch?: string | null;
  domain?: string | null;
  secret_ref?: string | null;
  method?: string | null;
  data_class?: string | null;
  taint?: string | null;
};

export type PolicyRuleGrant = {
  action_class: string;
  tier: string;
  match?: PolicyMatchGrant | null;
};

/** How strongly a host can hold a declared capability. */
export type Enforcement = "enforced" | "approval-gated" | "advisory" | "unsupported";

export type CompatibilityDowngrade = { capability: string; enforcement: Enforcement };

/** Even's computed answer to "can this host hold this manifest's declared policy?" */
export type CompatibilityReport = {
  host: string;
  author_claims_compatible: boolean;
  computed_compatible: boolean;
  declared: string[];
  downgraded: CompatibilityDowngrade[];
};

/** The install card: the policy sentence the runtime actually holds, plus auto mode. */
export type InstallCard = {
  policy?: string | null;
  auto_mode: boolean;
  auto_mode_notice?: string | null;
};

/** Scoped read access to the memory graph. Empty `modes` grants nothing. */
export type MemoryGrant = {
  modes: string[];
  entity_types: string[];
  trust_tiers: string[];
  since_days?: number | null;
};

/** One line describing what a memory grant actually permits. */
export function describeMemoryGrant(g?: MemoryGrant | null): string {
  if (!g || !g.modes?.length) return "no access";
  const parts = [g.modes.join(", ")];
  if (g.entity_types?.length) parts.push(`only ${g.entity_types.join("/")}`);
  if (g.trust_tiers?.length) parts.push(`${g.trust_tiers.join("/")} only`);
  if (g.since_days) parts.push(`last ${g.since_days}d`);
  return parts.join(" · ");
}

export type InstallRecord = {
  install_id: string;
  package_id: string;
  version: string;
  display_name?: string | null;
  description?: string | null;
  payload_digest: string;
  package_key: string;
  version_key: string;
  state: InstallState;
  registered_names: string[];
  components: InstalledComponentRecord[];
  installed_at: string;
  removed_at?: string | null;
  superseded_by?: string | null;
  unsigned_local_dev: boolean;
  signer_key_ids: string[];
  policy_grants?: PolicyGrants | null;
  // User-enabled "run without asking" mode: chats launch with the agent's own
  // permission prompts bypassed (credential paths stay denied).
  auto_mode: boolean;
  // Keys of user-defined secrets (values live in the OS keychain).
  custom_secrets: string[];
  // True when this package is bundled with Even (preinstalled).
  builtin: boolean;
};

export type VerifiedPackage = {
  package_id: string;
  version: string;
  publisher_id: string;
  payload_digest: string;
  signer_key_ids: string[];
  review_key_ids: string[];
  component_digests: string[];
};

export type AgentInfo = { id: string; label: string; present: boolean };

const nowUnix = () => Math.floor(Date.now() / 1000);

export const detectAgents = () => invoke<AgentInfo[]>("agents_detect");

export const canonicalDigest = (payloadJson: string) =>
  invoke<string>("even_agent_canonical_digest", { payloadJson });

export const parseManifest = (json: string) =>
  invoke<unknown>("even_agent_parse_manifest", { json });

export const verifyPackage = (
  envelopeJson: string,
  opts?: { enterpriseMode?: boolean; rootsJson?: string; revocationJson?: string }
) =>
  invoke<VerifiedPackage>("even_agent_verify_package", {
    envelopeJson,
    nowUnix: nowUnix(),
    enterpriseMode: opts?.enterpriseMode,
    rootsJson: opts?.rootsJson,
    revocationJson: opts?.revocationJson,
  });

export const listPackages = () => invoke<InstallRecord[]>("even_agent_list_packages");

/// One live process in an agent's registered process groups (chat turns run in
/// their own group, so background processes an agent leaves behind stay visible).
export type AgentProcess = {
  pid: number;
  pgid: number;
  agent: string;
  started_unix: number;
  rss_kb: number;
  cpu_pct: number;
  elapsed: string;
  command: string;
};

export const listAgentProcesses = (installId: string) =>
  invoke<AgentProcess[]>("even_agent_processes", { installId });

export const killAgentProcess = (installId: string, pid: number) =>
  invoke<void>("even_agent_process_kill", { installId, pid });

export const setAutoMode = (installId: string, enabled: boolean) =>
  invoke<InstallRecord>("even_agent_set_auto_mode", { installId, enabled, nowUnix: nowUnix() });

/** The card sentence derived from the persisted grants, plus the auto-mode override. */
export const installCard = (installId: string) =>
  invoke<InstallCard>("even_agent_install_card", { installId });

/** Even's computed per-host compatibility for a candidate manifest (pre-install). */
export const compatibilityReport = (manifestJson: string) =>
  invoke<CompatibilityReport[]>("even_agent_compatibility_report", { manifestJson });

/// Load a .even package from a local file path or an http(s) URL (returns its text).
export const loadSource = (source: string) => invoke<string>("even_agent_load_source", { source });

/// Native open dialog for a .even package; returns the chosen path (null if cancelled).
export const pickFile = () => invoke<string | null>("even_agent_pick_file");

export type ChatReply = { agent: string; text: string };
export type ModelInfo = { id: string; label: string };
/** `note`: why an installed agent has no models to pick (not signed in, …). */
export type AgentModels = { agent: string; models: ModelInfo[]; note?: string };

/// Send one chat turn to an installed agent; returns which agent answered + its reply.
/// `agent` picks the coding agent; `model` picks its model (empty = the agent default).
export const chatSend = (
  installId: string,
  message: string,
  opts?: { cwd?: string; agent?: string; model?: string }
) =>
  invoke<ChatReply>("even_agent_chat_send", {
    installId,
    message,
    cwd: opts?.cwd,
    agent: opts?.agent,
    model: opts?.model,
  });

export type ChatStreamMsg = {
  request_id: string;
  // "adopt": the agent began a reply no request is waiting on (a background
  // task finished, or a follow-up landed just after the last turn ended); it
  // carries install_id + thread so the UI can open a reply for it.
  // "bg_tasks": the background tasks running in a thread now (Claude only);
  // "bg_done": one of them ended. Both carry install_id + thread.
  kind: "delta" | "reasoning" | "tool" | "tool_result" | "session" | "done" | "error" | "adopt" | "bg_tasks" | "bg_done";
  text?: string;
  name?: string;
  session_id?: string;
  agent?: string;
  // Tool-call detail (params + output). toolId correlates a "tool" event with its
  // later "tool_result" so the UI fills one block.
  toolId?: string;
  toolInput?: string;
  toolOutput?: string;
  /** "tool_result": the tool did not work. */
  toolFailed?: boolean;
  /** When the event happened (ms). */
  at?: number;
  install_id?: string;
  thread?: string;
  tasks?: BgTask[];
  task?: BgTaskEnd;
  /** The event's number (see LiveRun). */
  seq?: number;
};

/** What a running (or just finished) reply has streamed so far, for a window
 *  that reloaded mid-answer. Live events numbered above `seq` follow it. */
export type LiveRun = {
  requestId: string;
  installId: string;
  thread?: string | null;
  adopted: boolean;
  done: boolean;
  seq: number;
  events: ChatStreamMsg[];
};
export const chatLive = () => invoke<LiveRun[]>("even_agent_chat_live");

/** The next turn of this thread starts a fresh session with only the last few
 *  messages, whatever its size. */
export const chatCompact = (installId: string, thread?: string) =>
  invoke<void>("even_agent_chat_compact", { installId, thread });

/** A background task (Bash run_in_background, a background sub-agent,
 *  Monitor) that outlives the turn that started it. */
export type BgTask = { id: string; kind: string; description: string; started_ms: number };
/** A background task ended. `status` is the CLI's word: completed, failed, stopped. */
export type BgTaskEnd = { id: string; status: string; summary: string; description: string; duration_ms?: number | null };

/** The background tasks running in every chat thread now (empty after an Even restart). */
export const chatBgTasks = () =>
  invoke<{ install_id: string; thread?: string; tasks: BgTask[] }[]>("even_agent_chat_bg_tasks");

/** A native notification titled with the agent's name. */
export const chatNotify = (installId: string, body: string) =>
  invoke<void>("even_agent_chat_notify", { installId, body });

/// Start a STREAMING chat turn. Results arrive as "even-agent-chat" Tauri events
/// (filter by requestId). Claude streams token-by-token; codex/opencode emit one delta.
export const chatStart = (
  installId: string,
  message: string,
  opts: {
    requestId: string;
    cwd?: string;
    agent?: string;
    model?: string;
    resumeSession?: string;
    thread?: string;
    // Where the user is talking from (the assistant only): desktop, phone,
    // telegram, or routine for its own scheduled turns.
    channel?: string;
    // File paths: listed for the agent to read; Claude also gets images inline.
    attachments?: string[];
    // The routine this turn runs (the assistant): one run per routine at a time.
    routine?: string;
    // The interrupted run this turn picks up after a restart (chatInterrupted).
    inflight?: string[];
  }
) =>
  invoke<void>("even_agent_chat_start", {
    installId,
    message,
    requestId: opts.requestId,
    cwd: opts.cwd,
    agent: opts.agent,
    model: opts.model,
    resumeSession: opts.resumeSession,
    // Which of the agent's threads this turn belongs to (omitted = the original
    // thread); the backend replays and records only that thread's turns.
    thread: opts.thread,
    channel: opts.channel,
    attachments: opts.attachments?.length ? opts.attachments : undefined,
    routine: opts.routine,
    inflight: opts.inflight?.length ? opts.inflight : undefined,
  });

/** What a chat thread had in flight when Even last quit: resume it, or only
 *  say why not ("too_old", "gave_up"). Given once per launch. */
export type InterruptedRun = {
  installId: string;
  thread?: string;
  action: "resume" | "too_old" | "gave_up";
  agent: string;
  model?: string | null;
  cwd?: string | null;
  sessionId?: string | null;
  channel: string;
  routineId?: string | null;
  inflight: string[];
  prompt: string;
  notice: string;
};
export const chatInterrupted = () => invoke<InterruptedRun[]>("even_agent_chat_interrupted");

/** The user stopped a thread: drop the turns waiting on it in the backend. */
export const chatCancel = (installId: string, thread?: string) =>
  invoke<string[]>("even_agent_chat_cancel", { installId, thread });

/// Stop ONE thread's turn: drop what waits on it and end the process its turn
/// runs in. The agent's other threads keep going. `requestIds`: the replies
/// running when the user pressed Stop; a stop that arrives after they ended
/// does not touch the next one.
export const chatStop = (installId: string, thread?: string, requestIds?: string[]) =>
  invoke<void>("even_agent_chat_stop", { installId, thread, requestIds });

/// Steer a RUNNING turn: deliver a follow-up into it without stopping it.
/// Resolves false when no steerable turn is running (queue it instead).
export const chatSteer = (installId: string, message: string, thread?: string, attachments?: string[]) =>
  invoke<boolean>("even_agent_chat_steer", {
    installId,
    message,
    thread,
    attachments: attachments?.length ? attachments : undefined,
  });

/// The coding agents this install can chat through (installed + registered).
export const chatAgents = (installId: string) =>
  invoke<string[]>("even_agent_chat_agents", { installId });

export type ChatTurn = { role: "user" | "assistant"; text: string; ts: number; thread?: string };

/// The agent's durable on-disk chat history (newest last), independent of localStorage.
export const chatHistory = (installId: string) =>
  invoke<ChatTurn[]>("even_agent_chat_history", { installId });

/// End the current thread on disk, so the next turn starts with no memory of it.
/// The transcript itself is kept — this marks a boundary in it, it does not delete.
export const chatReset = (installId: string, thread?: string) =>
  invoke<void>("even_agent_chat_reset", { installId, thread });

/// Per-agent model catalog (real, auto-updating from models.dev) for the picker.
export const agentModels = (installId: string) =>
  invoke<AgentModels[]>("even_agent_models", { installId });

/// An installed agent addressable as "@even-<slug>" in a chat message. The
/// slug list comes from Rust — the same list the message parser resolves
/// against — so the composer's suggestions can never drift from what works.
export type MentionEntry = {
  slug: string;
  install_id: string;
  name: string;
  description?: string;
};

export const agentMentions = () => invoke<MentionEntry[]>("even_agent_mentions");

export type AgentSecret = {
  secret_ref: string;
  name: string;
  consumer_component_id: string;
  max_ttl_seconds?: number | null;
  present: boolean;
  // User-defined key/value secret (vs one the package declares). The agent's
  // chats see it as EVEN_SECRET_<KEY>.
  custom: boolean;
};

/// The secrets this agent declares it needs + whether each is set (no values).
export const agentSecrets = (installId: string) =>
  invoke<AgentSecret[]>("even_agent_secrets", { installId });

/// Native multi-file picker for chat attachments; empty if cancelled.
export const pickAttachments = () => invoke<string[]>("even_agent_pick_attachments");

/// Save a pasted image to ~/.even/attachments and return its path.
export const savePasted = (dataB64: string, ext: string) =>
  invoke<string>("even_agent_save_pasted", { dataB64, ext });

/// Add or update a user-defined key/value secret for this agent.
export const agentSecretAdd = (installId: string, key: string, value: string) =>
  invoke<void>("even_agent_secret_add", { installId, key, value, nowUnix: nowUnix() });

/// Remove a user-defined secret (keychain value + key).
export const agentSecretRemove = (installId: string, key: string) =>
  invoke<void>("even_agent_secret_remove", { installId, key, nowUnix: nowUnix() });

/// Store a pasted secret by its manifest secret_ref (local-keychain).
export const secretSetRef = (secretRef: string, value: string) =>
  invoke<void>("even_secret_set_ref", { secretRef, value, nowUnix: nowUnix() });

/// Delete a stored secret by ref.
export const secretDelete = (secretRef: string) =>
  invoke<void>("even_secret_delete", { secretRef, nowUnix: nowUnix() });

export type WorkspaceInfo = { path: string; ready: boolean };

/// The agent's own working folder + whether it exists yet (consent gate).
export const agentWorkspace = (installId: string) =>
  invoke<WorkspaceInfo>("even_agent_workspace", { installId });

/// Create the agent's working folder (one-time consent to give it a place to work).
export const agentWorkspaceCreate = (installId: string) =>
  invoke<WorkspaceInfo>("even_agent_workspace_create", { installId });

export type InstallOpts = {
  agents: string[];
  enterpriseMode?: boolean;
  allowUnsigned?: boolean;
  unsignedReason?: string;
  localSource?: boolean;
  rootsJson?: string;
  revocationJson?: string;
};

/// Remove (uninstall) a package. Pass installId to remove one install, or packageId to
/// remove all active installs of that package. Owner-checked; CAS blobs are kept.
export const removePackage = (opts: { packageId?: string; installId?: string }) =>
  invoke<InstallRecord[]>("even_agent_remove_package", {
    packageId: opts.packageId,
    installId: opts.installId,
    nowUnix: nowUnix(),
  });

export const installPackage = (envelopeJson: string, opts: InstallOpts) =>
  invoke<InstallRecord>("even_agent_install_package", {
    envelopeJson,
    agents: opts.agents,
    enterpriseMode: opts.enterpriseMode,
    allowUnsigned: opts.allowUnsigned,
    unsignedReason: opts.unsignedReason,
    localSource: opts.localSource ?? true,
    nowUnix: nowUnix(),
    rootsJson: opts.rootsJson,
    revocationJson: opts.revocationJson,
  });

// ---- Audit ledger (S5) ----

export type LedgerEntry = {
  schema_version: number;
  seq: number;
  ts_unix_ms: number;
  prev_hash: string;
  entry_hash: string;
  component: string;
  actor: string;
  install_id?: string | null;
  package_id?: string | null;
  package_version?: string | null;
  package_digest?: string | null;
  decision?: string | null;
  reason_code?: string | null;
  obligations?: string[];
  policy_version?: string | null;
  correlation_id?: string | null;
  kind: { kind: string; [k: string]: unknown };
};

export type AuditVerifyReport = {
  ok: boolean;
  count: number;
  first_seq?: number | null;
  last_seq?: number | null;
  head_hash?: string | null;
  first_broken_seq?: number | null;
  truncated_tail: boolean;
  checkpoint_ok?: boolean | null;
  checkpoint_seq?: number | null;
  checkpoint_head_hash?: string | null;
  rollback_suspected: boolean;
};

export type LedgerHead = { seq: number; hash: string };

/// Walk the hash chain + validate the latest signed checkpoint.
export const auditVerify = () => invoke<AuditVerifyReport>("even_agent_audit_verify");

/// The most recent ledger entries (newest last) for a read-only viewer.
export const auditTail = (limit: number) => invoke<LedgerEntry[]>("even_agent_audit_tail", { limit });

/// Current head (seq + hash).
export const auditHead = () => invoke<LedgerHead>("even_agent_audit_get_head");

/// Sign a checkpoint over the current head (rollback-proofs the tail).
export const auditCheckpoint = () =>
  invoke<LedgerHead>("even_agent_audit_checkpoint", { nowUnix: nowUnix() });

/// Write a self-contained export bundle; returns the file path.
export const auditExport = (destDir?: string) =>
  invoke<string>("even_agent_audit_export", { destDir, nowUnix: nowUnix() });

export type SiemMode = "off" | "syslog_udp" | "https_ndjson";

/// Configure (or disable) best-effort forwarding of the audit ledger to a SIEM.
export const auditSiemConfig = (mode: SiemMode, endpoint: string, token?: string) =>
  invoke<void>("even_agent_audit_siem_config", { mode, endpoint, token });

// ---- Org catalog / approvals / RBAC (S6) ----

export type OrgRole = "admin" | "approver" | "installer" | "auditor";
export type ApprovalTier = "low" | "medium" | "high" | "critical";

export type ApprovalScope =
  | { kind: "package_install"; package_id: string; version: string; digest: string }
  | { kind: "secret_access"; install_id: string; secret_ref: string }
  | { kind: "capability"; install_id: string; capability: string };

export type OrgPolicySummary = {
  org_id: string;
  policy_version: number;
  enterprise_mode: boolean;
  role_count: number;
  catalog_count: number;
  revoked_count: number;
  expires_at?: number | null;
};

export type WhoAmI = { key_id: string; roles: OrgRole[]; enterprise: boolean };

export type ApprovalRequest = {
  request_id: string;
  scope: ApprovalScope;
  requested_at: number;
  policy_version: number;
  reason: string;
  tier: ApprovalTier;
};

export type GrantSummary = {
  grant_id: string;
  scope: ApprovalScope;
  approver_key_id: string;
  expires_at: number;
  valid: boolean;
};

/// Org policy summary (no keys). null = no policy (dev mode); throws if present-but-invalid.
export const orgPolicySummary = () =>
  invoke<OrgPolicySummary | null>("even_agent_org_policy_summary", { nowUnix: nowUnix() });

/// The local operator's key id + the roles the verified policy grants it.
export const orgWhoami = () => invoke<WhoAmI>("even_agent_org_whoami", { nowUnix: nowUnix() });

/// Pending install approval requests.
export const approvalsPending = () => invoke<ApprovalRequest[]>("even_agent_approvals_pending");

/// Approve a request: sign + store a scoped grant with the local keychain key (role-gated).
export const approvalGrant = (requestId: string) =>
  invoke<string>("even_agent_approval_grant", { requestId, nowUnix: nowUnix() });

/// Import an externally-signed grant file (verified against the org policy before storing).
export const approvalImport = (path: string) =>
  invoke<string>("even_agent_approval_import", { path, nowUnix: nowUnix() });

/// All grants on disk with a validity flag.
export const grantsList = () => invoke<GrantSummary[]>("even_agent_grants_list", { nowUnix: nowUnix() });

// ---- Identity: SSO assertions + SCIM rosters (GAP-8/9, signed-ed25519 local primitives) ----

export type VerifiedIdentity = { sub: string; email: string; roles: OrgRole[] };
export type RosterUser = { email: string; key_id?: string | null; roles: OrgRole[] };

/// Verify a signed SSO assertion against the pinned IdP-bridge key; returns identity + roles.
export const identityVerify = (assertionJson: string) =>
  invoke<VerifiedIdentity>("even_agent_identity_verify", { assertionJson, nowUnix: nowUnix() });

/// Import a signed user/group roster (verified against the org root key); returns user count.
export const rosterImport = (path: string) =>
  invoke<number>("even_agent_roster_import", { path, nowUnix: nowUnix() });

/// The stored roster's users (emails + roles).
export const rosterList = () => invoke<RosterUser[]>("even_agent_roster_list");

// Cross-instance refresh: the sidebar section and the chat panel each hold
// their own useAgentPackages state, and an install/remove in one must be seen
// by the other (the panel's superseded-tab remap depends on fresh records).
const PKG_EVENT = "even-agent-packages-changed";

// Shared across every useAgentPackages() instance. Each mount used to start
// from an empty list, so a freshly mounted agent panel (a layout switch
// remounts it) labelled its tabs with raw install ids until its own fetch came
// back, and a failed fetch wiped the names outright. Mounts now start from the
// last known list, concurrent fetches share one request, and a failure keeps
// what we had.
let cachedRecords: InstallRecord[] = [];
let inflight: Promise<InstallRecord[]> | null = null;
function fetchShared(): Promise<InstallRecord[]> {
  if (!inflight) {
    inflight = listPackages()
      .then((r) => (cachedRecords = r))
      .catch(() => cachedRecords)
      .finally(() => {
        inflight = null;
      });
  }
  return inflight;
}

export function useAgentPackages() {
  const [records, setRecords] = useState<InstallRecord[]>(cachedRecords);
  const [loading, setLoading] = useState(false);

  const fetchNow = useCallback(() => {
    setLoading(true);
    void fetchShared()
      .then(setRecords)
      .finally(() => setLoading(false));
  }, []);

  const refresh = useCallback(() => {
    fetchNow();
    window.dispatchEvent(new Event(PKG_EVENT));
  }, [fetchNow]);

  useEffect(() => {
    fetchNow();
    window.addEventListener(PKG_EVENT, fetchNow);
    return () => window.removeEventListener(PKG_EVENT, fetchNow);
  }, [fetchNow]);

  return { records, loading, refresh };
}
