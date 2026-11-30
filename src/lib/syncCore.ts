// Pure core of E2E-encrypted settings sync: key derivation, envelope
// encryption, keyring wrap/unwrap, conflict resolution, and the manifest of
// what syncs. No Tauri, no network, no localStorage import; everything here is
// unit-testable in plain Node (WebCrypto via globalThis.crypto).
//
// Crypto design (documented in docs/settings-sync.md):
// - A random 32-byte data key (DEK) encrypts every settings blob with
//   AES-256-GCM. The blob's logical key is bound in as additional
//   authenticated data, so a ciphertext cannot be replayed under another key.
// - The DEK is wrapped twice: under a key derived from the user's passphrase
//   and under a key derived from a one-time recovery code, both via
//   PBKDF2-SHA256 with 600,000 iterations and independent random salts.
// - The server stores only the wrapped DEKs, salts, KDF parameters, and a
//   SHA-256 hash of the DEK (the verifier). Nothing on the server can decrypt.

export const SYNC_KDF = "pbkdf2-sha256";
export const SYNC_KDF_ITERATIONS = 600_000;
const AAD_PREFIX = "even-sync:v1:";

// ── base64 helpers ───────────────────────────────────────────────────────────
export function toBase64(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

export function fromBase64(value: string): Uint8Array {
  const binary = atob(value);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

// ── key derivation + keyring ─────────────────────────────────────────────────
export type SyncKeyring = {
  kdf: string;
  kdf_iterations: number;
  salt_pass: string;
  wrapped_dek_pass: string;
  salt_recovery: string;
  wrapped_dek_recovery: string;
  verifier: string;
};

export class WrongPassphraseError extends Error {
  constructor() {
    super("The passphrase does not match this account's sync key.");
    this.name = "WrongPassphraseError";
  }
}

async function deriveKek(
  secret: string,
  salt: Uint8Array,
  iterations: number,
): Promise<CryptoKey> {
  const material = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret.normalize("NFKC")),
    "PBKDF2",
    false,
    ["deriveKey"],
  );
  return crypto.subtle.deriveKey(
    { name: "PBKDF2", hash: "SHA-256", salt: salt as BufferSource, iterations },
    material,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt", "decrypt"],
  );
}

export async function verifierOf(dek: Uint8Array): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", dek as BufferSource);
  return toBase64(new Uint8Array(digest));
}

// Recovery code: 20 random bytes rendered as 8 groups of 4 from an unambiguous
// alphabet (no 0/O/1/I). Shown once at setup; equivalent in power to the
// passphrase, so it can unlock sync on a machine where the passphrase is lost.
const RECOVERY_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
export function generateRecoveryCode(
  randomize: (bytes: Uint8Array) => Uint8Array = (b) => crypto.getRandomValues(b),
): string {
  const bytes = randomize(new Uint8Array(20));
  let out = "";
  for (let i = 0; i < 32; i++) {
    if (i > 0 && i % 4 === 0) out += "-";
    // 5 bits per character, sourced byte-by-byte with rejection-free folding.
    const bit = i * 5;
    const idx =
      ((bytes[bit >> 3] << 8) | (bytes[(bit >> 3) + 1] ?? 0)) >>
      (11 - (bit & 7));
    out += RECOVERY_ALPHABET[idx & 31];
  }
  return out;
}

export function normalizeRecoveryCode(code: string): string {
  return code.toUpperCase().replace(/[^A-Z2-9]/g, "");
}

async function wrapDek(kek: CryptoKey, dek: Uint8Array): Promise<string> {
  const nonce = crypto.getRandomValues(new Uint8Array(12));
  const sealed = new Uint8Array(
    await crypto.subtle.encrypt(
      { name: "AES-GCM", iv: nonce as BufferSource },
      kek,
      dek as BufferSource,
    ),
  );
  const packed = new Uint8Array(nonce.length + sealed.length);
  packed.set(nonce);
  packed.set(sealed, nonce.length);
  return toBase64(packed);
}

async function unwrapDek(kek: CryptoKey, wrapped: string): Promise<Uint8Array> {
  const packed = fromBase64(wrapped);
  const nonce = packed.slice(0, 12);
  const sealed = packed.slice(12);
  try {
    return new Uint8Array(
      await crypto.subtle.decrypt(
        { name: "AES-GCM", iv: nonce as BufferSource },
        kek,
        sealed as BufferSource,
      ),
    );
  } catch {
    throw new WrongPassphraseError();
  }
}

/** First-time setup: mint a random DEK, wrap it under the passphrase and a
 *  fresh recovery code, and return the server keyring row plus the secrets
 *  that stay on the client. */
export async function createKeyring(passphrase: string): Promise<{
  keyring: SyncKeyring;
  dek: Uint8Array;
  recoveryCode: string;
}> {
  const dek = crypto.getRandomValues(new Uint8Array(32));
  const recoveryCode = generateRecoveryCode();
  const saltPass = crypto.getRandomValues(new Uint8Array(16));
  const saltRecovery = crypto.getRandomValues(new Uint8Array(16));
  const [kekPass, kekRecovery] = await Promise.all([
    deriveKek(passphrase, saltPass, SYNC_KDF_ITERATIONS),
    deriveKek(normalizeRecoveryCode(recoveryCode), saltRecovery, SYNC_KDF_ITERATIONS),
  ]);
  const keyring: SyncKeyring = {
    kdf: SYNC_KDF,
    kdf_iterations: SYNC_KDF_ITERATIONS,
    salt_pass: toBase64(saltPass),
    wrapped_dek_pass: await wrapDek(kekPass, dek),
    salt_recovery: toBase64(saltRecovery),
    wrapped_dek_recovery: await wrapDek(kekRecovery, dek),
    verifier: await verifierOf(dek),
  };
  return { keyring, dek, recoveryCode };
}

/** Unlock the DEK on a new machine. Throws WrongPassphraseError before any
 *  data is touched when the secret does not match (GCM authentication plus an
 *  explicit verifier check). */
export async function unlockKeyring(
  keyring: SyncKeyring,
  secret: string,
  kind: "passphrase" | "recovery" = "passphrase",
): Promise<Uint8Array> {
  if (keyring.kdf !== SYNC_KDF) {
    throw new Error(`Unsupported sync KDF: ${keyring.kdf}`);
  }
  const salt = fromBase64(
    kind === "passphrase" ? keyring.salt_pass : keyring.salt_recovery,
  );
  const kek = await deriveKek(
    kind === "passphrase" ? secret : normalizeRecoveryCode(secret),
    salt,
    keyring.kdf_iterations,
  );
  const dek = await unwrapDek(
    kek,
    kind === "passphrase" ? keyring.wrapped_dek_pass : keyring.wrapped_dek_recovery,
  );
  if ((await verifierOf(dek)) !== keyring.verifier) throw new WrongPassphraseError();
  return dek;
}

// ── envelope encryption ──────────────────────────────────────────────────────
export type SyncEnvelope = { ciphertext: string; nonce: string };

export async function importDek(dek: Uint8Array): Promise<CryptoKey> {
  return crypto.subtle.importKey("raw", dek as BufferSource, "AES-GCM", false, [
    "encrypt",
    "decrypt",
  ]);
}

export async function encryptEnvelope(
  dekKey: CryptoKey,
  logicalKey: string,
  plaintext: string,
): Promise<SyncEnvelope> {
  const nonce = crypto.getRandomValues(new Uint8Array(12));
  const sealed = await crypto.subtle.encrypt(
    {
      name: "AES-GCM",
      iv: nonce as BufferSource,
      additionalData: new TextEncoder().encode(AAD_PREFIX + logicalKey),
    },
    dekKey,
    new TextEncoder().encode(plaintext),
  );
  return { ciphertext: toBase64(new Uint8Array(sealed)), nonce: toBase64(nonce) };
}

export async function decryptEnvelope(
  dekKey: CryptoKey,
  logicalKey: string,
  envelope: SyncEnvelope,
): Promise<string> {
  const opened = await crypto.subtle.decrypt(
    {
      name: "AES-GCM",
      iv: fromBase64(envelope.nonce) as BufferSource,
      additionalData: new TextEncoder().encode(AAD_PREFIX + logicalKey),
    },
    dekKey,
    fromBase64(envelope.ciphertext) as BufferSource,
  );
  return new TextDecoder().decode(opened);
}

// ── change detection ─────────────────────────────────────────────────────────
/** FNV-1a; cheap fingerprint for the change-detection loop (not security). */
export function fingerprint(value: string): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < value.length; i++) {
    hash ^= value.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return (hash >>> 0).toString(36);
}

// ── conflict resolution ──────────────────────────────────────────────────────
// Last-writer-wins on a per-key version counter. The remote version is the
// source of truth for ordering; a dirty local value re-pushed after a remote
// win would carry a higher version, which is exactly LWW.
export type SyncDecision = "push" | "pull" | "conflict-pull" | "none";

export function resolveConflict({
  localVersion,
  remoteVersion,
  localDirty,
}: {
  /** Highest version this device has seen/applied for the key (0 = never). */
  localVersion: number;
  /** Version currently on the server (0 = no row). */
  remoteVersion: number;
  /** The local value changed since it was last pushed/applied. */
  localDirty: boolean;
}): SyncDecision {
  if (remoteVersion > localVersion) return localDirty ? "conflict-pull" : "pull";
  if (localDirty) return "push";
  return "none";
}

/** The version a push writes: strictly above everything seen anywhere. */
export function nextVersion(localVersion: number, remoteVersion: number): number {
  return Math.max(localVersion, remoteVersion) + 1;
}

// ── the sync set (v1) ────────────────────────────────────────────────────────
// Synced: theme mode + active theme + custom themes, saved layout presets,
// sidebar section open/closed prefs, and keyboard shortcut remaps (key
// reserved; syncs as soon as remapping persists locally).
// Never synced: secrets, Even Connect keys, browser cookies/history/bookmarks,
// to-dos, workspaces, or anything containing paths or code.
export type StorageLike = {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
  listKeys(): string[];
};

export type SyncEntry = {
  key: string;
  label: string;
  /** Serialize the current local value; null = nothing stored locally. */
  collect(store: StorageLike): string | null;
  /** Apply a remote value locally (inverse of collect). */
  apply(store: StorageLike, value: string): void;
};

const single = (key: string, storageKey: string, label: string): SyncEntry => ({
  key,
  label,
  collect: (store) => store.getItem(storageKey),
  apply: (store, value) => store.setItem(storageKey, value),
});

const SIDEBAR_PREFIX = "even.sec.";

export const SYNC_ENTRIES: SyncEntry[] = [
  single("theme-mode", "even.theme.v1", "Theme mode"),
  single("theme-id", "even.theme-id.v1", "Active theme"),
  single("custom-themes", "even.custom-themes.v1", "Custom themes"),
  single("layouts", "even.savedLayouts.v1", "Layout presets"),
  single("shortcut-remaps", "even.shortcuts.v1", "Shortcut remaps"),
  {
    key: "sidebar-sections",
    label: "Sidebar sections",
    collect: (store) => {
      const sections: Record<string, string> = {};
      for (const key of store.listKeys().sort()) {
        if (!key.startsWith(SIDEBAR_PREFIX)) continue;
        const value = store.getItem(key);
        if (value != null) sections[key.slice(SIDEBAR_PREFIX.length)] = value;
      }
      return Object.keys(sections).length ? JSON.stringify(sections) : null;
    },
    apply: (store, value) => {
      let sections: Record<string, string>;
      try {
        sections = JSON.parse(value);
      } catch {
        return;
      }
      if (typeof sections !== "object" || sections === null) return;
      for (const [name, state] of Object.entries(sections)) {
        if (state === "0" || state === "1") store.setItem(SIDEBAR_PREFIX + name, state);
      }
    },
  },
];
