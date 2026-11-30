import { invoke } from "@tauri-apps/api/core";

export type TrustTier = "user_stated" | "api" | "dom" | "inferred";
export type DecayClass = "commitment" | "preference" | "identity" | "ephemeral";

export type FactSource = {
  episodeId: string;
  source: string;
  origin: string;
  ts: number;
};

export type Fact = {
  id: string;
  statement: string;
  subject: string;
  predicate: string;
  object: string | null;
  trustTier: TrustTier;
  decayClass: DecayClass;
  staged: boolean;
  confidence: number;
  tIngested: number;
  tInvalid: number | null;
  sources: FactSource[];
};

export type MemoryStatus = {
  episodes: number;
  unprocessed: number;
  facts: number;
  entities: number;
  staged: number;
  quarantined: number;
  dbBytes: number;
};

export type FactFilters = {
  search?: string;
  trustTiers?: TrustTier[];
  decayClasses?: DecayClass[];
  stagedOnly?: boolean;
  limit?: number;
};

export const TRUST_TIERS: TrustTier[] = ["user_stated", "api", "dom", "inferred"];
export const DECAY_CLASSES: DecayClass[] = ["commitment", "preference", "identity", "ephemeral"];

export const EMPTY_STATUS: MemoryStatus = {
  episodes: 0,
  unprocessed: 0,
  facts: 0,
  entities: 0,
  staged: 0,
  quarantined: 0,
  dbBytes: 0,
};

const MAX_LIMIT = 200;

function num(v: unknown): number {
  return typeof v === "number" && Number.isFinite(v) ? v : 0;
}

/** Params for `memory_query` facts mode. Empty filters are omitted so the
 *  backend keeps its own defaults. */
export function buildFactParams(f: FactFilters): Record<string, unknown> {
  const p: Record<string, unknown> = {
    limit: Math.min(Math.max(1, f.limit ?? 50), MAX_LIMIT),
  };
  const search = f.search?.trim();
  if (search) p.entity = search;
  if (f.trustTiers?.length) p.trust_tiers = f.trustTiers;
  if (f.decayClasses?.length) p.decay_classes = f.decayClasses;
  if (f.stagedOnly) p.staged = true;
  return p;
}

export function trustLabel(t: TrustTier): string {
  switch (t) {
    case "user_stated":
      return "you said this";
    case "api":
      return "from a connected service";
    case "dom":
      return "from a page";
    default:
      return "inferred";
  }
}

/** Short host for a URL-ish origin; the raw value when it is not a URL. */
export function originHost(origin: string): string {
  if (!origin) return "";
  try {
    return new URL(origin).host.replace(/^www\./, "");
  } catch {
    return origin;
  }
}

/** "terminal, 2h ago" / "example.com, Jun 3" — the receipt on a fact row. */
export function formatSourceChip(s: FactSource, now: number): string {
  const where = s.source === "browser" ? originHost(s.origin) || "a page" : s.source || "unknown";
  return `${where}, ${relativeTime(s.ts, now)}`;
}

export function relativeTime(ts: number, now: number): string {
  if (!ts) return "unknown time";
  const diff = Math.max(0, now - ts);
  const mins = Math.floor(diff / 60000);
  if (mins < 1) return "just now";
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  return new Date(ts).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/** Strip Nerd Font prompt glyphs (Unicode Private Use Area) and control bytes
 *  from captured terminal text. Capture strips these too; this is the render
 *  side, so records captured before that fix stop showing tofu boxes. */
export function cleanTerminalText(text: string): string {
  return (
    text
      // Whole escape sequences first: dropping the ESC byte alone would leave
      // the literal "[0m" behind as text.
      // eslint-disable-next-line no-control-regex
      .replace(/\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)/g, "")
      // eslint-disable-next-line no-control-regex
      .replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, "")
      // eslint-disable-next-line no-control-regex
      .replace(/\u001b[@-Z\\-_]/g, "")
      .replace(/[\u{E000}-\u{F8FF}\u{F0000}-\u{FFFFD}\u{100000}-\u{10FFFD}]/gu, "")
      // eslint-disable-next-line no-control-regex
      .replace(/[\u0000-\u0008\u000B-\u001F\u007F]/g, "")
      .replace(/[ \t]{2,}/g, " ")
      .trim()
  );
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`;
}

function toFact(raw: Record<string, unknown>): Fact {
  const details = Array.isArray(raw.source_details) ? raw.source_details : [];
  const ids = Array.isArray(raw.sources) ? (raw.sources as string[]) : [];
  const sources: FactSource[] = details.length
    ? details.map((d) => {
        const r = d as Record<string, unknown>;
        return {
          episodeId: String(r.episode_id ?? ""),
          source: String(r.source ?? ""),
          origin: String(r.origin ?? ""),
          ts: num(r.ts),
        };
      })
    : ids.map((id) => ({ episodeId: id, source: "", origin: "", ts: 0 }));

  return {
    id: String(raw.id ?? ""),
    statement: String(raw.statement ?? ""),
    subject: String(raw.subject ?? ""),
    predicate: String(raw.predicate ?? ""),
    object: raw.object == null ? null : String(raw.object),
    trustTier: (raw.trust_tier as TrustTier) ?? "inferred",
    decayClass: (raw.decay_class as DecayClass) ?? "ephemeral",
    staged: Boolean(raw.staged),
    confidence: num(raw.confidence),
    tIngested: num(raw.t_ingested),
    tInvalid: raw.t_invalid == null ? null : num(raw.t_invalid),
    sources,
  };
}

function factsFrom(res: unknown, key: string): Fact[] {
  const rows = (res as Record<string, unknown>)?.[key];
  if (!Array.isArray(rows)) return [];
  return rows.map((r) => toFact(r as Record<string, unknown>));
}

// Commands may not exist yet in a given build; every call degrades to a safe
// default rather than throwing into the pane.

/** memory_status returns { db_path, schema_version, counts: {...}, ... };
 *  flatten the counts the pane actually shows. */
export function statusFrom(raw: Record<string, unknown>): MemoryStatus {
  const c = (raw?.counts ?? {}) as Record<string, unknown>;
  return {
    episodes: num(c.episodes),
    unprocessed: num(c.episodes_unprocessed),
    facts: num(c.facts),
    entities: num(c.entities),
    staged: num(c.staged_facts),
    quarantined: num(c.quarantine),
    dbBytes: num(raw?.db_bytes),
  };
}

export async function getStatus(): Promise<MemoryStatus> {
  try {
    return statusFrom((await invoke("memory_status")) as Record<string, unknown>);
  } catch {
    return EMPTY_STATUS;
  }
}

/** `memory_query` facts mode for a caller that shapes its own params. The graph
 *  view needs `include_invalidated` and a higher limit than the fact list, so it
 *  builds its own params rather than widening [`buildFactParams`]. */
export async function queryFactsWith(params: Record<string, unknown>): Promise<Fact[]> {
  try {
    const res = await invoke("memory_query", { mode: "facts", paramsJson: JSON.stringify(params) });
    return factsFrom(res, "facts");
  } catch {
    return [];
  }
}

export async function queryFacts(filters: FactFilters): Promise<Fact[]> {
  return queryFactsWith(buildFactParams(filters));
}

/** An entity as the backend knows it: minted id, display name, coarse type. */
export type EntityRef = {
  id: string;
  name: string;
  entityType: string;
};

/** `memory_query` hops mode. Facts carry entity IDs, not names, so this is how
 *  the graph turns `ent_19a4f-2` into "even.dev". One call names the start
 *  entity plus everything reachable from it, so a handful of calls names most
 *  of a graph. Degrades to an empty list like every other call here. */
export async function queryHops(startEntity: string, depth = 4, limit = 500): Promise<EntityRef[]> {
  try {
    const res = (await invoke("memory_query", {
      mode: "hops",
      paramsJson: JSON.stringify({ start_entity: startEntity, depth, limit }),
    })) as Record<string, unknown>;
    const out: EntityRef[] = [];
    const push = (raw: unknown) => {
      const r = raw as Record<string, unknown> | null;
      if (!r || typeof r.id !== "string" || !r.id) return;
      out.push({
        id: r.id,
        name: String(r.name ?? r.id),
        entityType: String(r.entity_type ?? ""),
      });
    };
    push(res?.start);
    const nodes = Array.isArray(res?.nodes) ? res.nodes : [];
    for (const n of nodes) push((n as Record<string, unknown>)?.entity);
    return out;
  } catch {
    return [];
  }
}

export type Episode = {
  id: string;
  ts: number;
  source: string;
  origin: string;
  kind: string;
  snippet: string;
};

/** The raw captured record, newest first. Shown when capture is working but
 *  nothing has been distilled into a fact yet, so the pane never looks empty
 *  while Even is in fact recording. */
export async function recentEpisodes(limit = 50): Promise<Episode[]> {
  try {
    const res = (await invoke("memory_query", {
      mode: "recent",
      paramsJson: JSON.stringify({ limit }),
    })) as Record<string, unknown>;
    const rows = res?.episodes;
    if (!Array.isArray(rows)) return [];
    return rows.map((r) => {
      const o = r as Record<string, unknown>;
      return {
        id: String(o.id ?? ""),
        ts: num(o.ts),
        source: String(o.source ?? ""),
        origin: String(o.origin ?? ""),
        kind: String(o.kind ?? ""),
        snippet: String(o.snippet ?? ""),
      };
    });
  } catch {
    return [];
  }
}

export async function stagedList(limit = 50): Promise<Fact[]> {
  try {
    return factsFrom(await invoke("memory_staged_list", { limit }), "staged");
  } catch {
    return [];
  }
}

export async function updateFact(id: string, patch: { statement?: string; staged?: boolean }): Promise<boolean> {
  try {
    await invoke("memory_fact_update", {
      id,
      statement: patch.statement ?? null,
      staged: patch.staged ?? null,
    });
    return true;
  } catch {
    return false;
  }
}

export async function deleteFact(id: string): Promise<boolean> {
  try {
    await invoke("memory_fact_delete", { id });
    return true;
  } catch {
    return false;
  }
}

export async function decideStaged(id: string, accept: boolean): Promise<boolean> {
  try {
    await invoke("memory_staged_decide", { id, accept });
    return true;
  } catch {
    return false;
  }
}

export type ExportReport = {
  path: string;
  facts: number;
  episodes: number;
  entities: number;
  bytes: number;
};

/** Write the whole graph to a folder of plain files. Design principle 7:
 *  what Even knows is yours, in a form no tool is needed to read. */
export async function exportMemory(): Promise<ExportReport | null> {
  try {
    const r = (await invoke("memory_export", {})) as Record<string, unknown>;
    return {
      path: String(r?.path ?? ""),
      facts: num(r?.facts),
      episodes: num(r?.episodes),
      entities: num(r?.entities),
      bytes: num(r?.bytes),
    };
  } catch (e) {
    console.error("[memory] export failed", e);
    return null;
  }
}

export async function getSettings(): Promise<Record<string, unknown>> {
  try {
    return ((await invoke("memory_settings_get")) as Record<string, unknown>) ?? {};
  } catch {
    return {};
  }
}

export async function setSetting(key: string, value: unknown): Promise<boolean> {
  // The command takes the value as JSON, not a string: `memory_settings_set(key,
  // value: Value)`. Sending `valueJson` silently failed every save.
  try {
    await invoke("memory_settings_set", { key, value });
    return true;
  } catch (e) {
    // A settings write that fails must be visible, not swallowed: the whole
    // consent model depends on the user believing what the toggles say.
    console.error("[memory] settings save failed", key, e);
    return false;
  }
}

// ── WP21: agent-model distillation + cleanup ─────────────────────────────────

/** Whether an installed coding agent may act as the distillation executor.
 *  `supported: false` means its CLI has no verified way to run with tools
 *  disabled (codex today) and it must never be offered — `reason` says why. */
export type Tier2AgentSupport = {
  agent: string;
  installed: boolean;
  supported: boolean;
  reason: string | null;
};

export async function tier2Support(): Promise<Tier2AgentSupport[]> {
  try {
    const raw = (await invoke("memory_tier2_support")) as Array<Record<string, unknown>>;
    return (raw ?? []).map((r) => ({
      agent: String(r.agent ?? ""),
      installed: r.installed === true,
      supported: r.supported === true,
      reason: typeof r.reason === "string" ? r.reason : null,
    }));
  } catch (e) {
    console.error("[memory] tier2 support failed", e);
    return [];
  }
}

export type AgentModelInfo = { id: string; label: string };
export type AgentModelCatalog = { agent: string; models: AgentModelInfo[] };

/** Per-agent model catalog, from the same command the Even Agents chat model
 *  picker uses (empty install id = every installed agent). */
export async function agentModelCatalog(): Promise<AgentModelCatalog[]> {
  try {
    const raw = (await invoke("even_agent_models", { installId: "" })) as Array<Record<string, unknown>>;
    return (raw ?? []).map((r) => ({
      agent: String(r.agent ?? ""),
      models: Array.isArray(r.models)
        ? (r.models as Array<Record<string, unknown>>).map((m) => ({
            id: String(m.id ?? ""),
            label: String(m.label ?? ""),
          }))
        : [],
    }));
  } catch (e) {
    console.error("[memory] agent models failed", e);
    return [];
  }
}

export type CleanupProposal = {
  merges: Array<{ from_id: string; into_id: string; from_name: string; into_name: string; reason: string }>;
  rewrites: Array<{ fact_id: string; old_statement: string; new_statement: string; reason: string; user_stated: boolean }>;
  drops: Array<{ fact_id: string; statement: string; reason: string; user_stated: boolean }>;
  scanned_entities: number;
  scanned_facts: number;
  discarded: number;
  note: string | null;
};

export type CleanupApplied = {
  run_id: string;
  merged: number;
  rewritten: number;
  dropped: number;
  skipped: number;
};

/** Ask the configured model for a cleanup proposal. Changes nothing. */
export async function cleanupDryRun(): Promise<{ ok: true; proposal: CleanupProposal } | { ok: false; error: string }> {
  try {
    const raw = (await invoke("memory_cleanup", { dryRun: true })) as { proposal: CleanupProposal };
    return { ok: true, proposal: raw.proposal };
  } catch (e) {
    return { ok: false, error: String(e) };
  }
}

/** Apply a reviewed proposal. Soft-only on the backend: merges set
 *  merged_into, drops/rewrites invalidate rather than delete. */
export async function cleanupApply(
  proposal: CleanupProposal,
): Promise<{ ok: true; applied: CleanupApplied } | { ok: false; error: string }> {
  try {
    const raw = (await invoke("memory_cleanup_apply", { proposal })) as { applied: CleanupApplied };
    return { ok: true, applied: raw.applied };
  } catch (e) {
    return { ok: false, error: String(e) };
  }
}

/** Where the encrypted sync blobs live. Supplied by the signed-in frontend,
 *  which holds the session; the backend never reads a session from disk. */
export type MemorySyncEndpoint = {
  url: string;
  api_key: string;
  access_token: string;
  user_id: string;
};

/** The signed-in Even cloud session as an endpoint, or null when signed out.
 *
 *  The project and the session both come from `@/lib/cloud` — the same client
 *  the settings sync already authenticates with — so there is exactly one auth
 *  path and the user never types a URL.
 *
 *  Imported lazily on purpose: `cloud.ts` builds a Supabase client at module
 *  load, and the pure-logic parts of this module (the mappers below, the
 *  settings parser) are imported by tests and by surfaces that never sign in. */
export async function memorySyncEndpoint(): Promise<MemorySyncEndpoint | null> {
  try {
    const { cloud, SUPABASE_URL, SUPABASE_PUBLISHABLE_KEY } = await import("@/lib/cloud");
    const {
      data: { session },
    } = await cloud.auth.getSession();
    if (!session?.access_token || !session.user?.id) return null;
    return {
      url: SUPABASE_URL,
      api_key: SUPABASE_PUBLISHABLE_KEY,
      access_token: session.access_token,
      user_id: session.user.id,
    };
  } catch {
    return null;
  }
}

/** Whether the sync data key is unlocked on THIS machine.
 *
 *  Memory sync reuses the settings-sync DEK (one passphrase, not two), and that
 *  key is cached in the OS keychain when the user unlocks sync in the Cloud
 *  dialog. Signed in but locked is a real state with its own fix, so the UI
 *  checks for it rather than letting the user press Sync now and read an error
 *  afterwards. */
export async function syncKeyReady(userId: string): Promise<boolean> {
  try {
    return Boolean(await invoke<string | null>("cloud_sync_key_load", { userId }));
  } catch {
    return false;
  }
}

/** Hand the backend scheduler the current session, or clear it on sign-out.
 *  The token expires within the hour and the scheduler runs every fifteen
 *  minutes, so this is re-sent on every auth change, not just at start. */
export async function pushSyncEndpointToBackend(): Promise<void> {
  const endpoint = await memorySyncEndpoint();
  try {
    await invoke("memory_sync_endpoint_set", { endpoint });
  } catch {
    // An older build without the command: the scheduler simply never runs.
  }
}

let endpointRelayStarted = false;

/** Keep the backend's copy of the session fresh for as long as the app runs.
 *  Idempotent; hosted from a component that is always mounted, the same way
 *  `startSettingsSync` is. */
export function startMemorySyncEndpoint(): void {
  if (endpointRelayStarted) return;
  endpointRelayStarted = true;
  void (async () => {
    try {
      const { cloud } = await import("@/lib/cloud");
      await pushSyncEndpointToBackend();
      // Covers SIGNED_IN, SIGNED_OUT and TOKEN_REFRESHED alike: every one of
      // them changes what the scheduler must present to Supabase.
      cloud.auth.onAuthStateChange(() => void pushSyncEndpointToBackend());
    } catch {
      /* signed out or offline; the next app start tries again */
    }
  })();
}

/** One half of one sync attempt, as the backend recorded it. */
export type MemorySyncRun = {
  at: number;
  ok: boolean;
  /** The scheduler started it, rather than the user pressing Sync now. */
  scheduled: boolean;
  blobs: number;
  facts: number;
  episodes: number;
  /** More is waiting: the run hit a cap and the next one continues. */
  more: boolean;
  error: string | null;
};

/** How far this device has merged one other device's stream. */
export type MemorySyncCursor = {
  /** The other device's id. */
  device: string;
  /** "graph" or "episodes". */
  stream: string;
  seq: number;
};

export type MemorySyncStatus = {
  /** This machine's sync identity, or null when it has never synced. Asking
   *  about sync does not mint one. */
  deviceId: string | null;
  enabled: boolean;
  /** False when a managed policy forbids sync fleet-wide. */
  policyAllows: boolean;
  /** The backend holds a signed-in session, so the scheduler can run. */
  endpointReady: boolean;
  watermark: number;
  cursors: MemorySyncCursor[];
  intervalSecs: number;
  lastPush: MemorySyncRun | null;
  lastPull: MemorySyncRun | null;
};

export const EMPTY_SYNC_STATUS: MemorySyncStatus = {
  deviceId: null,
  enabled: false,
  policyAllows: true,
  endpointReady: false,
  watermark: 0,
  cursors: [],
  intervalSecs: 15 * 60,
  lastPush: null,
  lastPull: null,
};

function toSyncRun(raw: unknown): MemorySyncRun | null {
  const r = asObject(raw);
  if (!r) return null;
  return {
    at: num(r.at),
    ok: r.ok === true,
    scheduled: r.scheduled === true,
    blobs: num(r.blobs),
    facts: num(r.facts),
    episodes: num(r.episodes),
    more: r.more === true,
    error: typeof r.error === "string" && r.error ? r.error : null,
  };
}

/** Cursors arrive keyed `"<device>/<stream>": seq`, which is how they are
 *  stored. Split into rows the UI can render, newest-looking first is not
 *  meaningful here so they stay in the backend's stable order. */
function toSyncCursors(raw: unknown): MemorySyncCursor[] {
  const map = asObject(raw);
  if (!map) return [];
  const out: MemorySyncCursor[] = [];
  for (const [key, value] of Object.entries(map)) {
    const slash = key.lastIndexOf("/");
    if (slash <= 0) continue;
    out.push({ device: key.slice(0, slash), stream: key.slice(slash + 1), seq: num(value) });
  }
  return out;
}

/** Normalize `memory_sync_status`. Every field fails closed: a build whose
 *  backend predates a field reads as "off, nothing synced" rather than
 *  claiming a state it cannot see. */
export function parseSyncStatus(raw: Record<string, unknown>): MemorySyncStatus {
  const interval = num(raw?.interval_secs);
  return {
    deviceId: typeof raw?.device_id === "string" && raw.device_id ? raw.device_id : null,
    enabled: raw?.enabled === true,
    // Absent means an older backend that has no policy concept here; treating
    // that as "allowed" matches the gate, which only blocks on an explicit ban.
    policyAllows: raw?.policy_allows !== false,
    endpointReady: raw?.endpoint_ready === true,
    watermark: num(raw?.watermark),
    cursors: toSyncCursors(raw?.cursors),
    intervalSecs: interval > 0 ? interval : EMPTY_SYNC_STATUS.intervalSecs,
    lastPush: toSyncRun(raw?.last_push),
    lastPull: toSyncRun(raw?.last_pull),
  };
}

export async function syncStatus(): Promise<MemorySyncStatus> {
  try {
    return parseSyncStatus((await invoke("memory_sync_status")) as Record<string, unknown>);
  } catch {
    return EMPTY_SYNC_STATUS;
  }
}

/** What a push published. */
export type MemorySyncPushReport = {
  deviceId: string;
  blobs: number;
  facts: number;
  episodes: number;
  entities: number;
  edges: number;
  bytes: number;
  /** Rows this machine could not decrypt, so did not send. */
  unreadableSkipped: number;
  /** Rows too large for a blob. Retried on every later push. */
  oversizeSkipped: number;
  /** Hit a row cap: press again (or wait for the scheduler) for the rest. */
  more: boolean;
};

/** What a pull merged. Nothing here was deleted or overwritten: the merge is
 *  insert plus retract-earlier, by construction. */
export type MemorySyncPullReport = {
  deviceId: string;
  blobs: number;
  facts: number;
  factsInvalidated: number;
  entities: number;
  edges: number;
  episodes: number;
  /** Streams that could not advance, with the reason. */
  stalled: string[];
  /** Blobs the server no longer has. */
  gaps: string[];
  more: boolean;
};

export function toPushReport(raw: Record<string, unknown>): MemorySyncPushReport {
  return {
    deviceId: String(raw?.device_id ?? ""),
    blobs: num(raw?.blobs),
    facts: num(raw?.facts),
    episodes: num(raw?.episodes),
    entities: num(raw?.entities),
    edges: num(raw?.edges),
    bytes: num(raw?.bytes),
    unreadableSkipped: num(raw?.unreadable_skipped),
    oversizeSkipped: num(raw?.oversize_skipped),
    more: raw?.more === true,
  };
}

function strings(raw: unknown): string[] {
  return Array.isArray(raw) ? raw.filter((v): v is string => typeof v === "string") : [];
}

export function toPullReport(raw: Record<string, unknown>): MemorySyncPullReport {
  return {
    deviceId: String(raw?.device_id ?? ""),
    blobs: num(raw?.blobs_applied),
    facts: num(raw?.facts_inserted),
    factsInvalidated: num(raw?.facts_invalidated),
    entities: num(raw?.entities_inserted),
    edges: num(raw?.edges_inserted),
    episodes: num(raw?.episodes_inserted),
    stalled: strings(raw?.stalled),
    gaps: strings(raw?.gaps),
    more: raw?.more === true,
  };
}

/** Sync calls report their failure instead of throwing into the pane, because
 *  the reason matters to the user: "sync is locked on this device" and "the
 *  server is unreachable" have different fixes. */
export type SyncCallResult<T> = { ok: true; report: T } | { ok: false; error: string };

/** The message a rejected Tauri command carries, in a form worth showing. */
function callError(e: unknown): string {
  const text = typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
  return text.trim() || "Sync failed for an unknown reason.";
}

export async function syncPush(
  endpoint: MemorySyncEndpoint,
): Promise<SyncCallResult<MemorySyncPushReport>> {
  try {
    const raw = (await invoke("memory_sync_push", { endpoint })) as Record<string, unknown>;
    return { ok: true, report: toPushReport(raw) };
  } catch (e) {
    return { ok: false, error: callError(e) };
  }
}

export async function syncPull(
  endpoint: MemorySyncEndpoint,
): Promise<SyncCallResult<MemorySyncPullReport>> {
  try {
    const raw = (await invoke("memory_sync_pull", { endpoint })) as Record<string, unknown>;
    return { ok: true, report: toPullReport(raw) };
  } catch (e) {
    return { ok: false, error: callError(e) };
  }
}

function count(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** Agreement for a sentence that starts with [`count`]. */
function was(n: number): string {
  return n === 1 ? "was" : "were";
}

/** One sentence for what a "Sync now" just did, built from both reports.
 *
 *  Push and pull fail independently and for different reasons, so a half that
 *  worked is still reported: "published nothing, merged 40 facts" is a true
 *  and useful thing to read, and collapsing it to "sync failed" is not. */
export function summarizeSync(
  push: SyncCallResult<MemorySyncPushReport>,
  pull: SyncCallResult<MemorySyncPullReport>,
): { ok: boolean; text: string } {
  const parts: string[] = [];

  if (push.ok) {
    const { facts, episodes, blobs } = push.report;
    parts.push(
      blobs === 0
        ? "Nothing new to publish."
        : `Published ${count(facts, "fact")} and ${count(episodes, "episode")}.`,
    );
    if (push.report.unreadableSkipped > 0) {
      parts.push(
        `${count(push.report.unreadableSkipped, "row")} could not be decrypted on this device and stayed here.`,
      );
    }
    if (push.report.oversizeSkipped > 0) {
      const n = push.report.oversizeSkipped;
      parts.push(`${count(n, "row")} ${was(n)} too large to send.`);
    }
  } else {
    parts.push(`Could not publish: ${push.error}`);
  }

  if (pull.ok) {
    const { facts, factsInvalidated, episodes, blobs } = pull.report;
    if (blobs === 0) {
      parts.push("Nothing new from your other devices.");
    } else {
      parts.push(
        `Merged ${count(facts, "fact")} and ${count(episodes, "episode")} from your other devices.`,
      );
      if (factsInvalidated > 0) {
        parts.push(`${count(factsInvalidated, "fact")} ${was(factsInvalidated)} marked wrong elsewhere.`);
      }
    }
    if (pull.report.stalled.length) {
      parts.push(`${count(pull.report.stalled.length, "stream")} could not be read: ${pull.report.stalled[0]}`);
    }
    if (pull.report.gaps.length) {
      parts.push(`Some blobs are no longer on the server: ${pull.report.gaps[0]}`);
    }
  } else {
    parts.push(`Could not read your other devices: ${pull.error}`);
  }

  if ((push.ok && push.report.more) || (pull.ok && pull.report.more)) {
    parts.push("There is more waiting. Sync again to continue.");
  }

  const ok = push.ok && pull.ok && !(pull.ok && pull.report.stalled.length > 0);
  return { ok, text: parts.join(" ") };
}

/** What deleting the synced copy did. `cloudCleared: false` means the copy is
 *  STILL on the server; never show that as done. */
export type MemorySyncForgetReport = {
  blobsDeleted: number;
  cloudCleared: boolean;
  localCleared: boolean;
  error: string | null;
};

export async function syncForget(
  endpoint: MemorySyncEndpoint,
): Promise<SyncCallResult<MemorySyncForgetReport>> {
  try {
    const raw = (await invoke("memory_sync_forget", { endpoint })) as Record<string, unknown>;
    return {
      ok: true,
      report: {
        blobsDeleted: num(raw?.blobs_deleted),
        cloudCleared: raw?.cloud_cleared === true,
        localCleared: raw?.local_cleared === true,
        error: typeof raw?.error === "string" && raw.error ? raw.error : null,
      },
    };
  } catch (e) {
    return { ok: false, error: callError(e) };
  }
}

export type MemoryWipeResult = {
  /** True only when BOTH halves are settled: local cleared, and the cloud copy
   *  either deleted or never there. */
  ok: boolean;
  /** What happened to the synced copy. `cleared: false` with an `error` means
   *  it is still on the server — do not show this as a completed wipe. */
  cloud: { skipped: boolean; cleared: boolean; blobsDeleted?: number; error?: string | null };
};

/** Wipe all recorded memory (episodes, facts, entities, spool) while keeping
 *  capture preferences. The typed twin of the `memory_wipe` command.
 *
 *  Pass `endpoint` when the user is signed in: without it the local graph is
 *  cleared but a complete encrypted copy stays in the cloud, ready to be pulled
 *  back. The result reports that case rather than hiding it, so callers must
 *  check `ok` (or `cloud`) instead of assuming success. */
export async function wipeMemory(
  endpoint?: MemorySyncEndpoint,
): Promise<MemoryWipeResult> {
  try {
    const res = (await invoke("memory_wipe", { endpoint: endpoint ?? null })) as {
      ok?: boolean;
      cloud?: { skipped?: boolean; cleared?: boolean; blobs_deleted?: number; error?: string | null };
    };
    return {
      ok: res?.ok === true,
      cloud: {
        skipped: res?.cloud?.skipped === true,
        cleared: res?.cloud?.cleared === true,
        blobsDeleted: res?.cloud?.blobs_deleted,
        error: res?.cloud?.error ?? null,
      },
    };
  } catch (e) {
    return {
      ok: false,
      cloud: { skipped: true, cleared: false, error: String(e) },
    };
  }
}

// ---------- WP9b capture settings surface ----------

export type SourceName = "terminal" | "agent" | "todo" | "browser" | "folder";
export type BrowserMode = "allowlist" | "all_except";

export type MemorySources = Record<SourceName, boolean>;

export type BrowserRules = {
  mode: BrowserMode;
  allowlist: string[];
  blocklist: string[];
};

/** The typed view of the backend settings the settings pane edits. */
export type MemorySettings = {
  sources: MemorySources;
  browser: BrowserRules;
  retentionDays: number;
  pipelineEnabled: boolean;
  /** Let the user's own terminal sessions read the graph (read-only). */
  terminalAccess: boolean;
  /** Whole-file encryption of the graph database (SQLCipher). */
  encryptAtRest: boolean;
  /** Publish this graph, encrypted, so the user's other devices can merge it.
   *  Default false: memory never leaves the machine until it is turned on. */
  syncEnabled: boolean;
  /** WP21: which model distills captured text into memories. Off by default —
   *  nothing captured is sent to any model provider until the user picks one. */
  tier2: Tier2Settings;
};

export type Tier2Settings = {
  /** "agent" | "local" | "endpoint", or null when tier-2 is off. */
  mode: string | null;
  /** Agent CLI for "agent" mode ("claude" | "opencode"). */
  agent: string | null;
  /** Model id/alias; empty means the agent's default model. */
  model: string | null;
};

export const SOURCE_NAMES: SourceName[] = ["terminal", "agent", "todo", "browser", "folder"];

export const DEFAULT_SOURCES: MemorySources = {
  terminal: false,
  agent: false,
  todo: false,
  browser: false,
  folder: false,
};

export const DEFAULT_RETENTION_DAYS = 90;

/** Sentinel for "keep everything": the backend only accepts days >= 1, so a
 *  hundred years is the closest honest setting. */
export const KEEP_EVERYTHING_DAYS = 36500;

export const DEFAULT_BROWSER_RULES: BrowserRules = {
  mode: "allowlist",
  allowlist: [],
  blocklist: [],
};

function asObject(v: unknown): Record<string, unknown> | null {
  return v != null && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

/** Normalize whatever the backend returned into a typed, defaulted view. Every
 *  missing or malformed field fails closed: all sources off, empty allowlist. */
export function parseMemorySettings(raw: Record<string, unknown>): MemorySettings {
  const sources = { ...DEFAULT_SOURCES };
  const src = asObject(raw.sources);
  if (src) {
    for (const name of SOURCE_NAMES) {
      if (typeof src[name] === "boolean") sources[name] = src[name];
    }
  }

  const browser = { ...DEFAULT_BROWSER_RULES };
  const br = asObject(raw.browser);
  if (br) {
    if (br.mode === "allowlist" || br.mode === "all_except") browser.mode = br.mode;
    if (Array.isArray(br.allowlist)) browser.allowlist = br.allowlist.filter((d): d is string => typeof d === "string");
    if (Array.isArray(br.blocklist)) browser.blocklist = br.blocklist.filter((d): d is string => typeof d === "string");
  }

  const retention = raw.retention_days;
  const retentionDays =
    typeof retention === "number" && Number.isFinite(retention) && retention >= 1
      ? Math.floor(retention)
      : DEFAULT_RETENTION_DAYS;

  const pipelineObj = asObject(raw.pipeline);
  const pipelineEnabled = raw["pipeline.enabled"] === true || pipelineObj?.enabled === true;

  const terminalAccess = raw["terminal_access"] === true;
  const encryptAtRest = raw["encrypt_at_rest"] === true || raw["encrypt_at_rest"] === "true";
  // Strictly `true`, nothing looser. The backend refuses to store anything but
  // a boolean here, and a value this side read as "on" when the backend reads
  // it as "off" would mean the toggle lies about what leaves the machine.
  const syncEnabled = raw["sync.enabled"] === true;
  const str = (v: unknown): string | null => (typeof v === "string" && v.trim() !== "" ? v : null);
  const tier2: Tier2Settings = {
    mode: str(raw["tier2.mode"]),
    agent: str(raw["tier2.agent"]),
    model: str(raw["tier2.model"]),
  };
  return {
    sources,
    browser,
    retentionDays,
    pipelineEnabled,
    terminalAccess,
    encryptAtRest,
    syncEnabled,
    tier2,
  };
}

/** Flip one source, leaving every other source exactly as it was. Returns the
 *  same object when nothing would change. */
export function toggleSource(sources: MemorySources, name: SourceName, on: boolean): MemorySources {
  if (sources[name] === on) return sources;
  return { ...sources, [name]: on };
}

/** Normalize user input to a bare lowercase host for the browser allow/block
 *  lists, or null when it is not a usable site. Strips scheme, port, path,
 *  query, and a leading www. */
export function normalizeDomain(input: string): string | null {
  const s = input.trim();
  if (!s) return null;
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(s) && !/^https?:\/\//i.test(s)) return null;
  let host: string;
  try {
    host = new URL(/^https?:\/\//i.test(s) ? s : `https://${s}`).hostname.toLowerCase();
  } catch {
    return null;
  }
  host = host.replace(/^www\./, "").replace(/\.$/, "");
  const labels = host.split(".");
  if (labels.length < 2) return null;
  if (!labels.every((l) => l.length > 0 && /^[a-z0-9-]+$/.test(l) && !l.startsWith("-") && !l.endsWith("-"))) return null;
  return host;
}

/** Append a normalized host to a list, deduped case-insensitively. Returns the
 *  same array when the host is invalid or already present. */
export function addDomain(list: string[], raw: string): string[] {
  const host = normalizeDomain(raw);
  if (!host || list.some((d) => d.toLowerCase() === host)) return list;
  return [...list, host];
}

/** Remove a host from a list, case-insensitively. */
export function removeDomain(list: string[], raw: string): string[] {
  const host = (normalizeDomain(raw) ?? raw.trim().toLowerCase()).toLowerCase();
  return list.filter((d) => d.toLowerCase() !== host);
}
