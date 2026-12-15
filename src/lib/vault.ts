import { invoke } from "@tauri-apps/api/core";

// Assistant Vault (src-tauri/src/vault): cards, one-time codes and saved
// details the assistant can USE without seeing. These are the public shapes
// the backend returns; card numbers, CVCs, seeds and codes only cross into the
// UI on an explicit reveal after unlock (Touch ID, Windows Hello, the system
// password or the Even passphrase, per OS). Values are write-only: editing a
// card never reads its number or security code back.

export type Limits = {
  allowedSites: string[];
  maxPerUse: number | null;
  monthlyCap: number | null;
  currency: string;
  oneTime: boolean;
  alwaysAsk: boolean;
};

export type CardView = {
  id: string;
  label: string;
  brand: string;
  last4: string;
  expMonth: number;
  expYear: number;
  limits: Limits;
  used: boolean;
  monthSpent: number;
  month: string;
  /** The vault file was replaced by an older copy: refused until its limits are saved again. */
  recheck: boolean;
};

export type TotpView = {
  id: string;
  label: string;
  issuer: string;
  account: string;
  digits: number;
  period: number;
  sites: string[];
};

export type IdentityView = { id: string; label: string; fields: string[]; sites: string[] };

export type Address = { line1: string; line2: string; city: string; region: string; postal: string; country: string };

export type Identity = {
  id: string;
  label: string;
  givenName: string;
  familyName: string;
  email: string;
  phone: string;
  address: Address;
  sites: string[];
  createdMs: number;
};

export type VaultOverview = {
  cards: CardView[];
  totp: TotpView[];
  identities: IdentityView[];
  logins: { host: string; username: string }[];
  apiKeys: string[];
  secretHosts: Record<string, SecretHosts>;
  unlocked: boolean;
  error: string | null;
  unlockMethod: UnlockMethod;
  /** "Touch ID", "Windows Hello", "your system password", "your Even passphrase" */
  unlockLabel: string;
  storeBackend: string;
  /** What this system does not stop, in plain words. */
  limitsNote: string;
  passphraseUnset: boolean;
  /** Even can fill pages on this computer; when not, `fillNote` says why. */
  fillSupported: boolean;
  fillNote: string | null;
  /** The keychain refused (Deny clicked, or no login keychain). */
  keychainBlocked: boolean;
  /** No vault yet, so an Even passphrase can be used instead. */
  canUsePassphrase: boolean;
  vaultExists: boolean;
};

/** Errors from the backend that mean "the keychain refused". */
export const KEYCHAIN_BLOCKED = "keychain-blocked: ";

export type UnlockMethod = "touchId" | "windowsHello" | "systemPassword" | "passphrase";

export type SecretHosts = { hosts: string[]; strict: boolean };

/** The box the user clicked during a guided fill. */
export type GuidedBox = {
  id: string;
  site: string;
  /** This page's own site, a known payment provider, or on the card's list. */
  known: boolean;
  looksLike: string | null;
  refused: string | null;
};

/** A guided fill in progress (src-tauri/src/vault/guided.rs). */
export type GuidedView = {
  label: string;
  card: string;
  site: string;
  amount: string;
  step: string;
  stepName: string;
  done: string[];
  picked: GuidedBox | null;
  note: string;
};

/** What the bar says about the box the user clicked. */
export function guidedBox(v: Pick<GuidedView, "picked" | "stepName">): { text: string; warn: string; button: string } {
  const b = v.picked;
  if (!b) return { text: `Click the box for the ${v.stepName} on the page.`, warn: "", button: "" };
  if (b.refused) return { text: `That box belongs to ${b.site}.`, warn: b.refused, button: "" };
  const warn = [
    b.known ? "" : `Even does not know ${b.site}. Fill it only if you know who it is.`,
    b.looksLike ? `This looks like the box for the ${b.looksLike}.` : "",
  ]
    .filter(Boolean)
    .join(" ");
  return { text: `That box belongs to ${b.site}. Fill the ${v.stepName} there?`, warn, button: `Fill the ${v.stepName}` };
}

/** A scoped, expiring approval for one agent, card, site and amount cap. */
export type Grant = {
  id: string;
  actor: string;
  agent: string;
  itemId: string;
  itemLabel: string;
  site: string;
  currency: string;
  cap: number;
  usesLeft: number;
  expiresMs: number;
  createdMs: number;
};

/** The button text for the unlock: "Unlock with Touch ID". */
export function unlockVerb(ov: Pick<VaultOverview, "unlockMethod" | "unlockLabel"> | null | undefined): string {
  if (!ov) return "Unlock";
  if (ov.unlockMethod === "passphrase") return "Unlock with passphrase";
  if (ov.unlockMethod === "systemPassword") return "Unlock with system password";
  return `Unlock with ${ov.unlockLabel}`;
}

export const UNLOCK_AGAIN = "Not saved: the Vault locked again. Confirm to save; what you typed is kept.";

/**
 * Save after making sure the Vault is unlocked. The unlock lasts two minutes,
 * and filling in a card with its billing address often takes longer, so a
 * form opened while unlocked must confirm again (Touch ID etc.) at save time.
 * `unlock` returns at once when the Vault is still unlocked. Returns false,
 * without saving, when the user cancels the confirm.
 */
export async function saveUnlocked(unlock: () => Promise<boolean>, save: () => Promise<unknown>): Promise<boolean> {
  if (!(await unlock())) return false;
  await save();
  return true;
}

export type AuditRow = {
  ts: number;
  actor: string;
  action: string;
  item: string;
  site: string | null;
  amount: string | null;
  detail: string | null;
  outcome: string;
};

export const emptyAddress = (): Address => ({ line1: "", line2: "", city: "", region: "", postal: "", country: "" });

export const vault = {
  overview: () => invoke<VaultOverview>("vault_overview"),
  unlock: (passphrase?: string) => invoke<boolean>("vault_unlock", { passphrase: passphrase ?? null }),
  lock: () => invoke<void>("vault_lock"),
  /** The screen closed: end the unlock now. Agents can still ask to use items. */
  close: () => invoke<void>("vault_close"),
  usePassphrase: (passphrase: string) => invoke<boolean>("vault_use_passphrase", { passphrase }),
  saveCard: (card: {
    id?: string;
    label: string;
    number?: string;
    cvc?: string;
    expMonth: number;
    expYear: number;
    name: string;
    billing: Address;
  }) => invoke<CardView>("vault_card_save", { card }),
  setLimits: (id: string, limits: Limits) => invoke<CardView>("vault_card_limits", { id, limits }),
  revealCard: (id: string) =>
    invoke<{ number: string; cvc: string; name: string; billing: Address }>("vault_card_reveal", { id }),
  cardProfile: (id: string) => invoke<{ name: string; billing: Address }>("vault_card_profile", { id }),
  grants: () => invoke<Grant[]>("vault_grants"),
  revokeGrant: (id: string) => invoke<boolean>("vault_grant_revoke", { id }),
  setSecretHosts: (name: string, hosts: string[], strict: boolean) =>
    invoke<SecretHosts>("vault_secret_hosts_set", { name, hosts, strict }),
  addApiKey: (name: string, value: string, hosts: string[], strict: boolean) =>
    invoke<void>("vault_api_key_add", { name, value, hosts, strict }),
  removeApiKey: (name: string) => invoke<void>("vault_api_key_remove", { name }),
  deleteCard: (id: string) => invoke<void>("vault_card_delete", { id }),
  resetUsage: (id: string) => invoke<CardView>("vault_card_reset_usage", { id }),
  addTotp: (uri: string, label: string, sites: string[]) => invoke<TotpView>("vault_totp_add", { uri, label, sites }),
  addTotpQr: (image: string, label: string, sites: string[]) =>
    invoke<TotpView>("vault_totp_add_qr", { image, label, sites }),
  revealTotp: (id: string) => invoke<{ code: string; secondsLeft: number }>("vault_totp_reveal", { id }),
  deleteTotp: (id: string) => invoke<void>("vault_totp_delete", { id }),
  getIdentity: (id: string) => invoke<Identity>("vault_identity_get", { id }),
  saveIdentity: (identity: Identity) => invoke<IdentityView>("vault_identity_save", { identity }),
  deleteIdentity: (id: string) => invoke<void>("vault_identity_delete", { id }),
  revealLogin: (host: string, username: string) => invoke<string>("vault_login_reveal", { host, username }),
  deleteLogin: (host: string, username: string) => invoke<void>("vault_login_delete", { host, username }),
  guidedState: () => invoke<GuidedView | null>("vault_guided_state"),
  guidedAct: (action: "fill" | "skip" | "done", id?: string) =>
    invoke<boolean>("vault_guided_act", { action, id: id ?? null }),
  /** Ends when the user is done on the page, so it can take minutes. */
  guidedStart: (cardId: string, amount: string, currency: string, merchant: string) =>
    invoke<{ filled: boolean; reason: string }>("vault_guided_start", { cardId, amount, currency, merchant }),
  audit: (limit = 200) => invoke<AuditRow[]>("vault_audit", { limit }),
};

// ---------------------------------------------------------------- card input helpers
// Mirrors src-tauri/src/vault/model.rs, so the form can say what is wrong
// before anything is sent. The backend validates again.

export const digitsOf = (s: string) => s.replace(/\D/g, "");

export function brandOf(digits: string): string {
  const n = (len: number) => Number(digits.slice(0, len)) || 0;
  if (!digits) return "unknown";
  if (digits[0] === "4") return "visa";
  if ((n(2) >= 51 && n(2) <= 55) || (n(4) >= 2221 && n(4) <= 2720)) return "mastercard";
  if (n(2) === 34 || n(2) === 37) return "amex";
  if (n(4) === 6011 || n(2) === 65 || (n(3) >= 644 && n(3) <= 649)) return "discover";
  if (n(4) >= 3528 && n(4) <= 3589) return "jcb";
  if ([36, 38, 39].includes(n(2)) || (n(3) >= 300 && n(3) <= 305)) return "diners";
  if (n(2) === 62) return "unionpay";
  return "unknown";
}

export const BRAND_LABEL: Record<string, string> = {
  visa: "Visa",
  mastercard: "Mastercard",
  amex: "American Express",
  discover: "Discover",
  jcb: "JCB",
  diners: "Diners Club",
  unionpay: "UnionPay",
  maestro: "Maestro",
  unknown: "Card",
};

export function luhnOk(digits: string): boolean {
  if (!/^\d{12,19}$/.test(digits)) return false;
  let sum = 0;
  for (let i = 0; i < digits.length; i++) {
    let v = Number(digits[digits.length - 1 - i]);
    if (i % 2 === 1) {
      v *= 2;
      if (v > 9) v -= 9;
    }
    sum += v;
  }
  return sum % 10 === 0;
}

/** "4242424242424242" -> "4242 4242 4242 4242"; Amex 4-6-5. */
export function formatCardNumber(raw: string): string {
  const d = digitsOf(raw).slice(0, 19);
  const groups = brandOf(d) === "amex" ? [4, 6, 5] : [4, 4, 4, 4, 3];
  const out: string[] = [];
  let at = 0;
  for (const g of groups) {
    if (at >= d.length) break;
    out.push(d.slice(at, at + g));
    at += g;
  }
  return out.join(" ");
}

/** Parse "12/30", "12 / 2030", "1230" into [month, fullYear]. */
export function parseExpiry(raw: string): [number, number] | null {
  const m = raw.replace(/\s/g, "").match(/^(\d{1,2})\/?(\d{2}|\d{4})$/);
  if (!m) return null;
  const month = Number(m[1]);
  const year = m[2].length === 2 ? 2000 + Number(m[2]) : Number(m[2]);
  if (month < 1 || month > 12) return null;
  return [month, year];
}

/** What is wrong with a new card's number / expiry / CVC, or null. */
export function cardProblem(number: string, expiry: string, cvc: string, now = new Date()): string | null {
  const d = digitsOf(number);
  if (d.length < 13 || !luhnOk(d)) return "That card number is not valid. Check the digits.";
  const exp = parseExpiry(expiry);
  if (!exp) return "Enter the expiry as MM/YY.";
  const [m, y] = exp;
  if (y < now.getFullYear() || (y === now.getFullYear() && m < now.getMonth() + 1)) return "That card has expired.";
  const want = brandOf(d) === "amex" ? 4 : 3;
  if (!new RegExp(`^\\d{${want}}$`).test(cvc.trim())) return `The security code should be ${want} digits.`;
  return null;
}

// ---------------------------------------------------------------- money

const ZERO_DECIMALS = ["JPY", "KRW", "VND", "CLP", "ISK", "UGX", "XAF", "XOF", "PYG", "RWF", "KMF", "GNF", "VUV", "XPF", "DJF", "BIF"];
const THREE_DECIMALS = ["BHD", "KWD", "OMR", "JOD", "TND", "LYD", "IQD"];

export const currencyExponent = (cur: string) =>
  ZERO_DECIMALS.includes(cur) ? 0 : THREE_DECIMALS.includes(cur) ? 3 : 2;

/** "49.99" in USD -> 4999. Empty -> null. Invalid -> NaN. */
export function toMinor(raw: string, cur: string): number | null {
  const s = raw.replace(/[,\s]/g, "");
  if (!s) return null;
  if (!/^\d+(\.\d+)?$/.test(s)) return NaN;
  const exp = currencyExponent(cur);
  const [w, f = ""] = s.split(".");
  if (f.replace(/0+$/, "").length > exp) return NaN;
  return Number(w) * 10 ** exp + Number((f + "000").slice(0, exp) || 0);
}

export function formatMinor(minor: number, cur: string): string {
  const exp = currencyExponent(cur);
  return exp === 0 ? `${minor} ${cur}` : `${(minor / 10 ** exp).toFixed(exp)} ${cur}`;
}

export function limitsSummary(l: Limits): string {
  const parts: string[] = [];
  parts.push(l.alwaysAsk ? "Asks before use" : "Allowed within limits");
  if (l.allowedSites.length) parts.push(`only ${l.allowedSites.join(", ")}`);
  if (l.maxPerUse != null) parts.push(`max ${formatMinor(l.maxPerUse, l.currency)} per use`);
  if (l.monthlyCap != null) parts.push(`${formatMinor(l.monthlyCap, l.currency)} a month`);
  if (l.oneTime) parts.push("one-time card");
  return parts.join(" · ");
}
