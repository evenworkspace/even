import { invoke } from "@tauri-apps/api/core";
import { cloud } from "@/lib/cloud";
import {
  createKeyring,
  decryptEnvelope,
  encryptEnvelope,
  fingerprint,
  importDek,
  fromBase64,
  nextVersion,
  resolveConflict,
  toBase64,
  unlockKeyring,
  WrongPassphraseError,
  SYNC_ENTRIES,
  type StorageLike,
  type SyncKeyring,
} from "@/lib/syncCore";
import { reloadShortcuts } from "@/lib/shortcuts";
import { applyMode, loadMode } from "@/lib/theme";
import { applyActiveTheme } from "@/lib/themes/engine";
import { track } from "@/lib/telemetry";

// Live E2E settings-sync engine. All crypto is client-side (see syncCore.ts);
// the Supabase tables only ever hold ciphertext. The engine:
// - scans the synced settings every 2s and pushes a change after it has been
//   stable for 2s (trailing debounce);
// - pulls on start, on unlock/sign-in, and every 5 minutes;
// - is offline-tolerant: a failed push leaves the key dirty, so the next tick
//   retries; a failed pull just waits for the next interval;
// - respects managed policy: `sync_disabled` stops the engine and the UI
//   hides itself.
// The unwrapped data key (DEK) is cached in the OS keychain via Rust so the
// passphrase is only ever typed once per machine. The passphrase itself is
// never stored and never sent anywhere.

const STATE_KEY = "even.sync.v1";
const PULL_INTERVAL_MS = 5 * 60 * 1000;
const SCAN_INTERVAL_MS = 2_000;
const DEBOUNCE_MS = 2_000;

export type SyncState =
  | "off" // signed out, or sync never enabled
  | "locked" // enabled on the account, passphrase not entered on this machine
  | "wrong-passphrase"
  | "ok"
  | "offline"
  | "policy-disabled";

export type SyncStatus = {
  state: SyncState;
  syncedCount: number;
  lastSyncAt: string | null;
  /** Sync is set up on the account (a keyring row exists). */
  accountEnabled: boolean;
};

type PersistedState = {
  userId: string;
  versions: Record<string, { version: number; fp: string }>;
  lastSyncAt: string | null;
  paused?: "wrong-passphrase" | null;
};

type Policy = { sync_disabled?: boolean; managed?: boolean };
let policyPromise: Promise<Policy> | null = null;
export function syncPolicy(): Promise<Policy> {
  if (!policyPromise) {
    policyPromise = invoke<Policy>("policy_get").catch(() => ({}) as Policy);
  }
  return policyPromise;
}

// ── local storage adapter ────────────────────────────────────────────────────
const store: StorageLike = {
  getItem: (key) => localStorage.getItem(key),
  setItem: (key, value) => localStorage.setItem(key, value),
  removeItem: (key) => localStorage.removeItem(key),
  listKeys: () => {
    const keys: string[] = [];
    for (let i = 0; i < localStorage.length; i++) {
      const key = localStorage.key(i);
      if (key) keys.push(key);
    }
    return keys;
  },
};

function loadState(userId: string): PersistedState {
  try {
    const parsed = JSON.parse(localStorage.getItem(STATE_KEY) ?? "null");
    if (parsed && parsed.userId === userId && typeof parsed.versions === "object") {
      return parsed as PersistedState;
    }
  } catch {
    /* fresh state below */
  }
  return { userId, versions: {}, lastSyncAt: null, paused: null };
}

function saveState(state: PersistedState): void {
  try {
    localStorage.setItem(STATE_KEY, JSON.stringify(state));
  } catch {
    /* quota; state rebuilds from the server on next pull */
  }
}

// ── DEK cache (OS keychain via Rust; in-memory fallback) ─────────────────────
let memoryDek: Uint8Array | null = null;

async function cacheDek(userId: string, dek: Uint8Array): Promise<void> {
  memoryDek = dek;
  try {
    await invoke("cloud_sync_key_store", { userId, dekBase64: toBase64(dek) });
  } catch {
    /* keychain unavailable; the in-memory copy covers this session */
  }
}

async function cachedDek(userId: string): Promise<Uint8Array | null> {
  if (memoryDek) return memoryDek;
  try {
    const value = await invoke<string | null>("cloud_sync_key_load", { userId });
    if (value) {
      memoryDek = fromBase64(value);
      return memoryDek;
    }
  } catch {
    /* fall through */
  }
  return null;
}

async function clearDek(userId: string): Promise<void> {
  memoryDek = null;
  try {
    await invoke("cloud_sync_key_clear", { userId });
  } catch {
    /* nothing to clear */
  }
}

// ── status + subscribers ─────────────────────────────────────────────────────
let status: SyncStatus = {
  state: "off",
  syncedCount: 0,
  lastSyncAt: null,
  accountEnabled: false,
};
const listeners = new Set<(status: SyncStatus) => void>();

export function syncStatus(): SyncStatus {
  return status;
}

export function onSyncStatus(cb: (status: SyncStatus) => void): () => void {
  listeners.add(cb);
  return () => {
    listeners.delete(cb);
  };
}

function setStatus(next: Partial<SyncStatus>): void {
  status = { ...status, ...next };
  for (const cb of listeners) cb(status);
}

// ── server I/O ───────────────────────────────────────────────────────────────
async function fetchKeyring(userId: string): Promise<SyncKeyring | null> {
  const { data, error } = await cloud
    .from("sync_keyring")
    .select("kdf,kdf_iterations,salt_pass,wrapped_dek_pass,salt_recovery,wrapped_dek_recovery,verifier")
    .eq("user_id", userId)
    .maybeSingle();
  if (error) throw error;
  return (data as SyncKeyring | null) ?? null;
}

type RemoteBlob = { key: string; ciphertext: string; nonce: string; version: number };

async function fetchBlobs(userId: string): Promise<RemoteBlob[]> {
  const { data, error } = await cloud
    .from("sync_blobs")
    .select("key,ciphertext,nonce,version")
    .eq("user_id", userId);
  if (error) throw error;
  return (data as RemoteBlob[]) ?? [];
}

// ── engine ───────────────────────────────────────────────────────────────────
let engineUserId: string | null = null;
let scanTimer: number | null = null;
let pullTimer: number | null = null;
let lastChangeAt = 0;
let cycleRunning = false;
let started = false;

async function currentUserId(): Promise<string | null> {
  const {
    data: { session },
  } = await cloud.auth.getSession();
  return session?.user.id ?? null;
}

/** Re-apply live surfaces after remote settings landed in localStorage. */
function reapplyLive(changedKeys: string[]): void {
  if (changedKeys.some((key) => key.startsWith("theme"))) {
    applyMode(loadMode());
    applyActiveTheme();
  }
  if (changedKeys.includes("shortcut-remaps")) reloadShortcuts();
  // Layouts and sidebar sections read localStorage on mount; they pick the
  // new values up on next render without a live re-apply hook.
}

async function pull(userId: string, dek: Uint8Array): Promise<void> {
  const state = loadState(userId);
  const remote = await fetchBlobs(userId);
  const dekKey = await importDek(dek);
  const applied: string[] = [];
  for (const blob of remote) {
    const entry = SYNC_ENTRIES.find((item) => item.key === blob.key);
    if (!entry) continue; // a newer client synced a key this build predates
    const local = state.versions[blob.key] ?? { version: 0, fp: "" };
    const currentValue = entry.collect(store);
    const localDirty = currentValue != null && fingerprint(currentValue) !== local.fp;
    const decision = resolveConflict({
      localVersion: local.version,
      remoteVersion: blob.version,
      localDirty,
    });
    if (decision !== "pull" && decision !== "conflict-pull") continue;
    if (decision === "conflict-pull") {
      console.warn(
        `[sync] conflict on "${blob.key}": remote v${blob.version} beats local edit (last-writer-wins)`,
      );
    }
    let value: string;
    try {
      value = await decryptEnvelope(dekKey, blob.key, blob);
    } catch {
      console.warn(`[sync] cannot decrypt "${blob.key}"; leaving local value`);
      continue;
    }
    entry.apply(store, value);
    state.versions[blob.key] = { version: blob.version, fp: fingerprint(value) };
    applied.push(blob.key);
  }
  state.lastSyncAt = new Date().toISOString();
  saveState(state);
  if (applied.length) reapplyLive(applied);
  setStatus({
    state: "ok",
    syncedCount: Object.keys(state.versions).length,
    lastSyncAt: state.lastSyncAt,
    accountEnabled: true,
  });
}

async function pushDirty(userId: string, dek: Uint8Array): Promise<void> {
  const state = loadState(userId);
  const dekKey = await importDek(dek);
  let pushed = false;
  for (const entry of SYNC_ENTRIES) {
    const value = entry.collect(store);
    if (value == null) continue;
    const local = state.versions[entry.key] ?? { version: 0, fp: "" };
    const fp = fingerprint(value);
    if (fp === local.fp) continue;
    // Pull runs before push in a cycle, so local.version is the highest
    // version seen anywhere; the push strictly exceeds it.
    const version = nextVersion(local.version, 0);
    const envelope = await encryptEnvelope(dekKey, entry.key, value);
    const { error } = await cloud.from("sync_blobs").upsert(
      {
        user_id: userId,
        key: entry.key,
        ciphertext: envelope.ciphertext,
        nonce: envelope.nonce,
        version,
        updated_at: new Date().toISOString(),
      },
      { onConflict: "user_id,key" },
    );
    if (error) throw error;
    state.versions[entry.key] = { version, fp };
    pushed = true;
  }
  if (pushed) {
    state.lastSyncAt = new Date().toISOString();
    setStatus({
      state: "ok",
      syncedCount: Object.keys(state.versions).length,
      lastSyncAt: state.lastSyncAt,
    });
  }
  saveState(state);
}

/** One full cycle: pull remote winners, then push local changes. */
async function cycle(kind: "pull" | "push"): Promise<void> {
  if (cycleRunning || !engineUserId) return;
  const userId = engineUserId;
  const state = loadState(userId);
  if (state.paused === "wrong-passphrase") return;
  const dek = await cachedDek(userId);
  if (!dek) {
    setStatus({ state: "locked", accountEnabled: status.accountEnabled });
    return;
  }
  cycleRunning = true;
  try {
    if (kind === "pull") await pull(userId, dek);
    await pushDirty(userId, dek);
  } catch (error) {
    // Offline or a transient server error: dirty keys stay dirty and the next
    // scan/pull tick retries. Nothing is lost.
    console.warn("[sync] cycle failed; will retry:", error);
    setStatus({ state: "offline" });
  } finally {
    cycleRunning = false;
  }
}

function scanTick(): void {
  if (!engineUserId) return;
  // Only scan while the engine can actually push (ok) or should retry
  // (offline); locked/paused states would just hammer the keychain.
  if (status.state !== "ok" && status.state !== "offline") return;
  const state = loadState(engineUserId);
  if (state.paused === "wrong-passphrase") return;
  let dirty = false;
  for (const entry of SYNC_ENTRIES) {
    const value = entry.collect(store);
    if (value == null) continue;
    const local = state.versions[entry.key];
    if (!local || fingerprint(value) !== local.fp) {
      dirty = true;
      break;
    }
  }
  if (!dirty) return;
  if (!lastChangeAt) lastChangeAt = Date.now();
  // Trailing debounce: push once the tree has been dirty for >= DEBOUNCE_MS.
  if (Date.now() - lastChangeAt >= DEBOUNCE_MS) {
    lastChangeAt = 0;
    void cycle("push");
  }
}

async function startEngineFor(userId: string): Promise<void> {
  engineUserId = userId;
  let keyring: SyncKeyring | null = null;
  try {
    keyring = await fetchKeyring(userId);
  } catch {
    setStatus({ state: "offline" });
    return;
  }
  if (!keyring) {
    setStatus({ state: "off", accountEnabled: false });
    return;
  }
  const state = loadState(userId);
  setStatus({
    accountEnabled: true,
    syncedCount: Object.keys(state.versions).length,
    lastSyncAt: state.lastSyncAt,
  });
  if (state.paused === "wrong-passphrase") {
    setStatus({ state: "wrong-passphrase" });
    return;
  }
  if (!(await cachedDek(userId))) {
    setStatus({ state: "locked" });
    return;
  }
  await cycle("pull");
}

function stopEngine(): void {
  engineUserId = null;
  memoryDek = null;
  setStatus({ state: "off", accountEnabled: false, syncedCount: 0, lastSyncAt: null });
}

/** Idempotent app-level start. Called once from SettingsMenu on mount. */
export function startSettingsSync(): void {
  if (started) return;
  started = true;
  void (async () => {
    const policy = await syncPolicy();
    if (policy.sync_disabled) {
      setStatus({ state: "policy-disabled" });
      return;
    }
    const userId = await currentUserId();
    if (userId) void startEngineFor(userId);
    cloud.auth.onAuthStateChange((_event, session) => {
      const nextId = session?.user.id ?? null;
      if (nextId === engineUserId) return;
      if (nextId) void startEngineFor(nextId);
      else stopEngine();
    });
    scanTimer = window.setInterval(scanTick, SCAN_INTERVAL_MS);
    pullTimer = window.setInterval(() => void cycle("pull"), PULL_INTERVAL_MS);
  })();
}

/** Test/HMR hygiene only. */
export function stopSettingsSync(): void {
  if (scanTimer) clearInterval(scanTimer);
  if (pullTimer) clearInterval(pullTimer);
  scanTimer = pullTimer = null;
  started = false;
  stopEngine();
}

// ── user actions (wired to the Cloud dialog) ─────────────────────────────────

/** First-time setup: create the account keyring, cache the DEK, push
 *  everything. Returns the recovery code to show exactly once. */
export async function enableSync(passphrase: string): Promise<string> {
  const userId = await currentUserId();
  if (!userId) throw new Error("Sign in first to turn on settings sync.");
  if (passphrase.length < 8) {
    throw new Error("Use a sync passphrase of at least 8 characters.");
  }
  if (await fetchKeyring(userId)) {
    throw new Error(
      "Sync is already set up for this account. Enter your existing passphrase instead.",
    );
  }
  const { keyring, dek, recoveryCode } = await createKeyring(passphrase);
  const { error } = await cloud
    .from("sync_keyring")
    .insert({ user_id: userId, ...keyring });
  if (error) throw error;
  await cacheDek(userId, dek);
  saveState({ userId, versions: {}, lastSyncAt: null, paused: null });
  engineUserId = userId;
  setStatus({ state: "ok", accountEnabled: true });
  track("sync.toggled", { enabled: true });
  await cycle("push");
  return recoveryCode;
}

/** Unlock on an additional machine with the passphrase or the recovery code.
 *  A wrong secret is detected against the server-side verifier before any
 *  local or remote data is touched. */
export async function unlockSync(
  secret: string,
  kind: "passphrase" | "recovery" = "passphrase",
): Promise<void> {
  const userId = await currentUserId();
  if (!userId) throw new Error("Sign in first to unlock settings sync.");
  const keyring = await fetchKeyring(userId);
  if (!keyring) throw new Error("Sync is not set up for this account yet.");
  const state = loadState(userId);
  try {
    const dek = await unlockKeyring(keyring, secret, kind);
    await cacheDek(userId, dek);
  } catch (error) {
    if (error instanceof WrongPassphraseError) {
      state.paused = "wrong-passphrase";
      saveState(state);
      setStatus({ state: "wrong-passphrase", accountEnabled: true });
    }
    throw error;
  }
  state.paused = null;
  saveState(state);
  engineUserId = userId;
  setStatus({ state: "ok", accountEnabled: true });
  await cycle("pull");
}

/** Turn sync off on this device. With `deleteServerData`, also remove every
 *  server-side row (ciphertext and keyring) for the account. */
export async function disableSync(deleteServerData: boolean): Promise<void> {
  const userId = await currentUserId();
  if (userId) {
    if (deleteServerData) {
      const blobs = await cloud.from("sync_blobs").delete().eq("user_id", userId);
      if (blobs.error) throw blobs.error;
      const keyring = await cloud.from("sync_keyring").delete().eq("user_id", userId);
      if (keyring.error) throw keyring.error;
    }
    await clearDek(userId);
  }
  localStorage.removeItem(STATE_KEY);
  stopEngine();
  track("sync.toggled", { enabled: false });
}

/** Manual "sync now" from the UI. */
export async function syncNowSettings(): Promise<void> {
  const userId = await currentUserId();
  if (!userId) throw new Error("Sign in first.");
  if (engineUserId !== userId) await startEngineFor(userId);
  else await cycle("pull");
}
