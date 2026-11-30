import { describe, expect, it } from "vitest";
import {
  createKeyring,
  decryptEnvelope,
  encryptEnvelope,
  fingerprint,
  generateRecoveryCode,
  importDek,
  nextVersion,
  normalizeRecoveryCode,
  resolveConflict,
  unlockKeyring,
  verifierOf,
  WrongPassphraseError,
  SYNC_ENTRIES,
  SYNC_KDF_ITERATIONS,
  type StorageLike,
} from "./syncCore";

// In tests we shrink PBKDF2 rounds indirectly by exercising the real keyring
// only where the cost is paid once; the envelope tests use a raw test key.
const TEST_DEK = new Uint8Array(32).map((_, index) => index * 7 + 1);

function memoryStore(seed: Record<string, string> = {}): StorageLike {
  const map = new Map(Object.entries(seed));
  return {
    getItem: (key) => map.get(key) ?? null,
    setItem: (key, value) => void map.set(key, value),
    removeItem: (key) => void map.delete(key),
    listKeys: () => [...map.keys()],
  };
}

describe("envelope encryption", () => {
  it("round-trips a settings payload under a test key", async () => {
    const dekKey = await importDek(TEST_DEK);
    const plaintext = JSON.stringify({ mode: "dark", themeId: "nothing" });
    const envelope = await encryptEnvelope(dekKey, "theme-mode", plaintext);
    expect(envelope.ciphertext).not.toContain("dark");
    await expect(
      decryptEnvelope(dekKey, "theme-mode", envelope),
    ).resolves.toBe(plaintext);
  });

  it("binds the logical key as AAD so blobs cannot be swapped between keys", async () => {
    const dekKey = await importDek(TEST_DEK);
    const envelope = await encryptEnvelope(dekKey, "theme-mode", "dark");
    await expect(decryptEnvelope(dekKey, "layouts", envelope)).rejects.toThrow();
  });

  it("produces a fresh nonce per encryption", async () => {
    const dekKey = await importDek(TEST_DEK);
    const first = await encryptEnvelope(dekKey, "layouts", "[]");
    const second = await encryptEnvelope(dekKey, "layouts", "[]");
    expect(first.nonce).not.toBe(second.nonce);
    expect(first.ciphertext).not.toBe(second.ciphertext);
  });
});

describe("keyring", () => {
  it("unlocks with the passphrase and the recovery code, rejects a wrong passphrase", async () => {
    const { keyring, dek, recoveryCode } = await createKeyring("correct horse battery");
    expect(keyring.kdf_iterations).toBe(SYNC_KDF_ITERATIONS);
    expect(keyring.verifier).toBe(await verifierOf(dek));
    await expect(unlockKeyring(keyring, "correct horse battery")).resolves.toEqual(dek);
    await expect(
      unlockKeyring(keyring, recoveryCode, "recovery"),
    ).resolves.toEqual(dek);
    await expect(unlockKeyring(keyring, "wrong passphrase")).rejects.toThrow(
      WrongPassphraseError,
    );
  }, 60_000);

  it("formats recovery codes from an unambiguous alphabet", () => {
    const code = generateRecoveryCode();
    expect(code).toMatch(/^([A-HJ-NP-Z2-9]{4}-){7}[A-HJ-NP-Z2-9]{4}$/);
    expect(normalizeRecoveryCode(code.toLowerCase().replace(/-/g, " "))).toBe(
      code.replace(/-/g, ""),
    );
    expect(generateRecoveryCode()).not.toBe(code);
  });
});

describe("conflict resolution (last-writer-wins)", () => {
  it("pulls when the server is ahead and local is clean", () => {
    expect(
      resolveConflict({ localVersion: 3, remoteVersion: 5, localDirty: false }),
    ).toBe("pull");
  });

  it("keeps the newer remote value when both sides changed", () => {
    expect(
      resolveConflict({ localVersion: 3, remoteVersion: 5, localDirty: true }),
    ).toBe("conflict-pull");
  });

  it("pushes a local edit when the server has nothing newer", () => {
    expect(
      resolveConflict({ localVersion: 5, remoteVersion: 5, localDirty: true }),
    ).toBe("push");
    expect(
      resolveConflict({ localVersion: 0, remoteVersion: 0, localDirty: true }),
    ).toBe("push");
  });

  it("does nothing when both sides are level and clean", () => {
    expect(
      resolveConflict({ localVersion: 5, remoteVersion: 5, localDirty: false }),
    ).toBe("none");
  });

  it("advances the version past everything seen", () => {
    expect(nextVersion(3, 5)).toBe(6);
    expect(nextVersion(5, 3)).toBe(6);
    expect(nextVersion(0, 0)).toBe(1);
  });
});

describe("sync manifest", () => {
  it("collects and applies the v1 settings set", () => {
    const source = memoryStore({
      "even.theme.v1": "dark",
      "even.theme-id.v1": "nothing",
      "even.savedLayouts.v1": '[{"id":"ly1","name":"Focus","order":["center"]}]',
      "even.sec.Skills": "1",
      "even.sec.To-do": "0",
      "even.todos.v1": '["never synced"]',
    });
    const target = memoryStore();
    for (const entry of SYNC_ENTRIES) {
      const value = entry.collect(source);
      if (value != null) entry.apply(target, value);
    }
    expect(target.getItem("even.theme.v1")).toBe("dark");
    expect(target.getItem("even.theme-id.v1")).toBe("nothing");
    expect(target.getItem("even.savedLayouts.v1")).toContain("Focus");
    expect(target.getItem("even.sec.Skills")).toBe("1");
    expect(target.getItem("even.sec.To-do")).toBe("0");
    // Explicitly out of scope: to-dos (and secrets, keys, browser data).
    expect(target.getItem("even.todos.v1")).toBeNull();
  });

  it("ignores malformed sidebar payloads instead of corrupting state", () => {
    const entry = SYNC_ENTRIES.find((item) => item.key === "sidebar-sections")!;
    const target = memoryStore();
    entry.apply(target, "not json");
    entry.apply(target, '{"Skills":"purge"}');
    expect(target.listKeys()).toEqual([]);
  });

  it("fingerprints change with content", () => {
    expect(fingerprint("a")).not.toBe(fingerprint("b"));
    expect(fingerprint("same")).toBe(fingerprint("same"));
  });
});
