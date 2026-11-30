// Mask credential-shaped strings before a conversation leaves this machine.
//
// Applied at the push boundary in usePagerChat, so it covers every REMOTE
// surface (the phone pager and Telegram) from one place. The desktop panel
// renders the unredacted messages: you are sitting at the trusted machine, and
// a redactor that hides your own output there costs more than it protects.
//
// Deliberately mirrored by a Rust copy at the Telegram send boundary
// (src-tauri/src/telegram.rs). That one is the backstop for anything that ever
// reaches Telegram without passing through here; keep the rules in step.

/** Vendor prefixes worth masking on sight. Kept, so you can tell WHICH key. */
const SECRET_PREFIXES = [
  "sk-", "sk_live_", "sk_test_", "rk_live_", "pk_live_",
  "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_",
  "xoxb-", "xoxp-", "xoxa-", "xoxs-", "xapp-",
  "AKIA", "ASIA", "AIza", "SG.", "shpat_", "shpss_", "glpat-",
  "npm_", "dop_v1_", "doo_v1_", "hf_", "phx_", "phc_", "sbp_", "sq0atp-",
];

/** Assignment names whose VALUE is a credential. */
const SECRET_NAMES = [
  "key", "apikey", "token", "secret", "password", "passwd", "pwd",
  "auth", "authorization", "credential", "credentials", "session",
  "bearer", "access", "refresh", "signature", "privatekey",
];

const TOKEN_CHARS = /[A-Za-z0-9_\-.=:+/@]/;

function nameIsSecretish(name: string): boolean {
  const n = name.replace(/[^A-Za-z0-9]/g, "").toLowerCase();
  if (!n) return false;
  return SECRET_NAMES.some((k) => n === k || n.endsWith(k) || n.startsWith(k));
}

function valueIsSecretish(v: string): boolean {
  if (v.length < 12) return false;
  if (SECRET_PREFIXES.some((p) => v.startsWith(p))) return true;
  // JWT: three base64url segments.
  if (v.startsWith("eyJ") && (v.match(/\./g) ?? []).length >= 2) return true;
  // Telegram bot token: <digits>:<35ish chars>.
  const i = v.indexOf(":");
  if (i > 0) {
    const id = v.slice(0, i);
    const rest = v.slice(i + 1);
    if (/^\d+$/.test(id) && rest.length >= 30 && /^[A-Za-z0-9_-]+$/.test(rest)) return true;
  }
  return false;
}

// A last resort for tokens no prefix or assignment identifies: long, and mixing
// case AND digits. That is what random secrets look like and what most other
// things are not — a git SHA is single-case hex, a UUID has no uppercase, a path
// has slashes, an identifier rarely mixes all three at this length.
function looksLikeRandomToken(v: string): boolean {
  if (v.length < 24 || v.includes("/") || v.includes(".")) return false;
  let lower = false, upper = false, digit = false;
  for (const c of v) {
    if (c >= "a" && c <= "z") lower = true;
    else if (c >= "A" && c <= "Z") upper = true;
    else if (c >= "0" && c <= "9") digit = true;
    else if (!"_-+=".includes(c)) return false;
  }
  return lower && upper && digit;
}

function mask(v: string): string {
  const p = SECRET_PREFIXES.find((x) => v.startsWith(x));
  return p ? `${p}[redacted]` : "[redacted]";
}

/** Credentials inside a connection string: postgres://user:pass@host. */
function redactUrlCredentials(v: string): string | null {
  const s = v.indexOf("://");
  if (s < 0) return null;
  const rest = v.slice(s + 3);
  const at = rest.indexOf("@");
  if (at < 0) return null;
  const creds = rest.slice(0, at);
  const c = creds.indexOf(":");
  if (c < 0) return null;
  return `${v.slice(0, s)}://${creds.slice(0, c)}:[redacted]${rest.slice(at)}`;
}

function redactToken(tok: string): string {
  // NAME=value / NAME:value where NAME reads like a credential.
  let cut = -1;
  let width = 0;
  const eq = tok.indexOf("=");
  if (eq >= 0) {
    cut = eq;
    width = 1;
  } else {
    const colon = tok.indexOf(":");
    if (colon >= 0 && !tok.slice(colon).startsWith("://")) {
      cut = colon;
      width = 1;
    }
  }
  if (cut >= 0) {
    const name = tok.slice(0, cut);
    const value = tok.slice(cut + width);
    if (nameIsSecretish(name) && value.length >= 8) {
      return `${name}${tok.slice(cut, cut + width)}[redacted]`;
    }
  }
  const url = redactUrlCredentials(tok);
  if (url) return url;
  if (valueIsSecretish(tok) || looksLikeRandomToken(tok)) return mask(tok);
  return tok;
}

/**
 * Mask credential-shaped strings in free text. Errs toward masking: a false
 * positive costs readability, a miss costs a credential.
 */
export function redactSecrets(text: string): string {
  if (!text) return text;

  // Whole PEM blocks first — line-based, so token scanning cannot help.
  let out = "";
  let rest = text;
  for (;;) {
    const b = rest.indexOf("-----BEGIN");
    if (b < 0) break;
    out += rest.slice(0, b);
    const after = rest.slice(b);
    const e = after.indexOf("-----END");
    const close = e >= 0 ? after.indexOf("-----", e + 8) : -1;
    out += "[redacted key block]";
    rest = close >= 0 ? after.slice(close + 5) : "";
  }
  out += rest;

  let result = "";
  let tok = "";
  for (const c of out) {
    if (TOKEN_CHARS.test(c)) {
      tok += c;
    } else {
      if (tok) result += redactToken(tok);
      tok = "";
      result += c;
    }
  }
  if (tok) result += redactToken(tok);
  return result;
}

/** Deep-redact any string inside a JSON-ish value (tool inputs and outputs). */
export function redactValue(v: unknown): unknown {
  if (typeof v === "string") return redactSecrets(v);
  if (Array.isArray(v)) return v.map(redactValue);
  if (v && typeof v === "object") {
    const out: Record<string, unknown> = {};
    for (const [k, val] of Object.entries(v as Record<string, unknown>)) out[k] = redactValue(val);
    return out;
  }
  return v;
}

// ---------- chat messages ----------

type Part = { type: string; text?: string; tool?: Record<string, unknown> };
type Msg = {
  parts?: Part[];
  reasoning?: string;
  errorText?: string;
  [k: string]: unknown;
};

/**
 * Redact a whole conversation snapshot on its way to a remote surface. Returns
 * new objects; the caller's state (what the desktop renders) is untouched.
 */
export function redactMessages<T extends Msg>(messages: T[]): T[] {
  return messages.map((m) => {
    const next: Msg = { ...m };
    if (Array.isArray(m.parts)) {
      next.parts = m.parts.map((p) => {
        if (p.type === "text") return { ...p, text: redactSecrets(p.text ?? "") };
        if (p.type === "tool" && p.tool) {
          const t = p.tool;
          return {
            ...p,
            tool: {
              ...t,
              input: redactValue(t.input),
              output: redactValue(t.output),
              errorText: typeof t.errorText === "string" ? redactSecrets(t.errorText) : t.errorText,
            },
          };
        }
        return p;
      });
    }
    if (typeof m.reasoning === "string") next.reasoning = redactSecrets(m.reasoning);
    if (typeof m.errorText === "string") next.errorText = redactSecrets(m.errorText);
    return next as T;
  });
}
