//! Defensive secret redaction — the Rust twin of `src/lib/redact.ts` and the
//! `SECRET_PATTERNS` from `src/lib/recorderCore.ts`, with labelled
//! `[REDACTED:<label>]` replacements.
//!
//! Applied by the spool ingester at ingest time even though producers already
//! redact (defense in depth: one bad producer must not leak into the graph).
//! Two passes, mirroring the JS:
//!
//! 1. **Phase A — regex rules.** The recorderCore pattern table (exact labels)
//!    plus the redact.ts vendor-prefix table (labels chosen per family). The
//!    PEM-block rule runs first so a key body is never partially matched by a
//!    narrower token rule, exactly like both JS files.
//! 2. **Phase B — token scan.** The redact.ts tokenizer: `NAME=value` /
//!    `NAME:value` assignments where the name reads like a credential, URL
//!    credentials (`scheme://user:pass@host`), JWTs and Telegram bot tokens
//!    that slip past Phase A, and the "long, mixed-case-and-digits" random
//!    token heuristic.
//!
//! Both passes are idempotent and cannot re-match their own `[REDACTED:…]`
//! output, so `redact(redact(x)) == redact(x)`.

use std::sync::OnceLock;

use regex::Regex;

/// (pattern, label) — ordered; PEM first. Kept in one table so the twin can be
/// diffed against `recorderCore.ts`'s SECRET_PATTERNS + `redact.ts`'s
/// SECRET_PREFIXES at a glance.
const PHASE_A_RULES: &[(&str, &str)] = &[
    // Whole PEM blocks (unterminated → to end of text), body never token-scanned.
    (
        r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)",
        "private-key",
    ),
    // Any other PEM block (certificates, CSRs, public keys, …) — a cert chain
    // can still pinpoint a machine, and partial matches would leak the body.
    (
        r"(?s)-----BEGIN [A-Z0-9 ]+-----.*?(?:-----END [A-Z0-9 ]+-----|$)",
        "pem-block",
    ),
    // OpenAI / Anthropic style keys.
    (r"\bsk-[A-Za-z0-9_-]{16,}", "api-key"),
    (r"\bsk_(?:live|test)_[A-Za-z0-9_-]{16,}", "api-key"),
    (r"\brk_live_[A-Za-z0-9_-]{16,}", "api-key"),
    (r"\bpk_live_[A-Za-z0-9_-]{16,}", "api-key"),
    (r"\bAIza[A-Za-z0-9_-]{20,}", "api-key"),
    // GitHub tokens: classic (ghp_), oauth (gho_), user (ghu_), server (ghs_),
    // refresh (ghr_), and fine-grained (github_pat_).
    (r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}", "github-token"),
    (r"\bgithub_pat_[A-Za-z0-9_]{20,}", "github-token"),
    // AWS access key ids (AKIA = access key, ASIA = session key).
    (r"\bAKIA[0-9A-Z]{16}\b", "aws-key"),
    (r"\bASIA[A-Za-z0-9]{16,}", "aws-key"),
    // Slack tokens: xoxb-, xoxa-, xoxp-, xoxr-, xoxs-, and app-level xapp-.
    (r"\bxox[baprs]-[A-Za-z0-9-]{10,}", "slack-token"),
    (r"\bxapp-[A-Za-z0-9-]{10,}", "slack-token"),
    // JWTs (three base64url segments starting with eyJ).
    (
        r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,}",
        "jwt",
    ),
    // Remaining redact.ts vendor prefixes, labelled per family.
    (r"\bSG\.[A-Za-z0-9_-]{16,}", "api-key"),
    (r"\bshpat_[A-Za-z0-9_]{16,}", "shopify-token"),
    (r"\bshpss_[A-Za-z0-9_]{16,}", "shopify-token"),
    (r"\bglpat-[A-Za-z0-9_-]{16,}", "gitlab-token"),
    (r"\bnpm_[A-Za-z0-9_]{16,}", "npm-token"),
    (r"\bdop_v1_[A-Za-z0-9_]{16,}", "do-token"),
    (r"\bdoo_v1_[A-Za-z0-9_]{16,}", "do-token"),
    (r"\bhf_[A-Za-z0-9_]{16,}", "hf-token"),
    (r"\bphx_[A-Za-z0-9_]{16,}", "posthog-token"),
    (r"\bphc_[A-Za-z0-9_]{16,}", "posthog-token"),
    (r"\bsbp_[A-Za-z0-9_]{16,}", "supabase-token"),
    (r"\bsq0atp-[A-Za-z0-9_-]{16,}", "square-token"),
    // Telegram bot tokens: <digits>:<35ish chars>. Guarded by length so plain
    // times and ratios never trip it.
    (r"\b[0-9]{6,12}:[A-Za-z0-9_-]{30,}", "bot-token"),
];

/// Assignment names whose VALUE is a credential (redact.ts SECRET_NAMES).
const SECRET_NAMES: &[&str] = &[
    "key", "apikey", "token", "secret", "password", "passwd", "pwd", "auth",
    "authorization", "credential", "credentials", "session", "bearer", "access",
    "refresh", "signature", "privatekey",
];

fn rules() -> &'static Vec<(Regex, &'static str)> {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    RULES.get_or_init(|| {
        PHASE_A_RULES
            .iter()
            .map(|(re, label)| (Regex::new(re).expect("memory redact pattern must compile"), *label))
            .collect()
    })
}

/// Replace every secret-shaped substring with `[REDACTED:<label>]`. Idempotent.
pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for (re, label) in rules() {
        out = re.replace_all(&out, format!("[REDACTED:{label}]").as_str()).into_owned();
    }
    let mut result = String::with_capacity(out.len());
    let mut tok = String::new();
    for c in out.chars() {
        if token_char(c) {
            tok.push(c);
        } else {
            if !tok.is_empty() {
                result.push_str(&redact_token(&tok));
                tok.clear();
            }
            result.push(c);
        }
    }
    if !tok.is_empty() {
        result.push_str(&redact_token(&tok));
    }
    result
}

/// redact.ts TOKEN_CHARS: characters that can belong to a single token.
fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '=' | ':' | '+' | '/' | '@')
}

/// redact.ts nameIsSecretish: strip non-alphanumerics, lowercase, then compare
/// / prefix / suffix against the credential name list.
fn name_is_secretish(name: &str) -> bool {
    let n: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if n.is_empty() {
        return false;
    }
    SECRET_NAMES.iter().any(|k| n == *k || n.starts_with(k) || n.ends_with(k))
}

/// redact.ts looksLikeRandomToken: long, no slashes/dots, mixes case AND
/// digits. The shape of random secrets — not git shas (single-case hex),
/// UUIDs (no uppercase), paths (slashes), or identifiers (rarely all three).
fn looks_like_random_token(v: &str) -> bool {
    if v.len() < 24 || v.contains('/') || v.contains('.') {
        return false;
    }
    let mut lower = false;
    let mut upper = false;
    let mut digit = false;
    for c in v.chars() {
        if c.is_ascii_lowercase() {
            lower = true;
        } else if c.is_ascii_uppercase() {
            upper = true;
        } else if c.is_ascii_digit() {
            digit = true;
        } else if !"_-+=".contains(c) {
            return false;
        }
    }
    lower && upper && digit
}

/// redact.ts redactUrlCredentials: `scheme://user:pass@host` → keep scheme,
/// user and host, redact the password.
fn redact_url_credentials(v: &str) -> Option<String> {
    let s = v.find("://")?;
    let rest = &v[s + 3..];
    let at = rest.find('@')?;
    let creds = &rest[..at];
    let c = creds.find(':')?;
    Some(format!(
        "{}://{}:[REDACTED:secret]{}",
        &v[..s],
        &creds[..c],
        &rest[at..]
    ))
}

/// redact.ts valueIsSecretish: prefixes (already handled in Phase A) plus the
/// two structural shapes that slip through: 2-segment JWTs and bot tokens.
fn value_is_secretish(v: &str) -> bool {
    if v.len() < 12 {
        return false;
    }
    if v.starts_with("eyJ") && v.matches('.').count() >= 2 {
        return true;
    }
    let i = v.find(':').unwrap_or(0);
    if i > 0 {
        let id = &v[..i];
        let rest = &v[i + 1..];
        if id.chars().all(|c| c.is_ascii_digit())
            && rest.len() >= 30
            && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return true;
        }
    }
    false
}

/// redact.ts redactToken, with labels. Returns the token either unchanged or
/// with the credential portion swapped for `[REDACTED:<label>]`.
fn redact_token(tok: &str) -> String {
    // NAME=value / NAME:value where the name reads like a credential.
    if let Some(eq) = tok.find('=') {
        if name_is_secretish(&tok[..eq]) && tok[eq + 1..].len() >= 8 {
            return format!("{}[REDACTED:secret]", &tok[..=eq]);
        }
    } else if let Some(colon) = tok.find(':') {
        if !tok[colon..].starts_with("://")
            && name_is_secretish(&tok[..colon])
            && tok[colon + 1..].len() >= 8
        {
            return format!("{}[REDACTED:secret]", &tok[..=colon]);
        }
    }
    if let Some(url) = redact_url_credentials(tok) {
        return url;
    }
    if value_is_secretish(tok) {
        return if tok.starts_with("eyJ") {
            "[REDACTED:jwt]".to_string()
        } else {
            "[REDACTED:bot-token]".to_string()
        };
    }
    if looks_like_random_token(tok) {
        return "[REDACTED:secret]".to_string();
    }
    tok.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_recorder_core_patterns() {
        assert_eq!(
            redact("export KEY=sk-ant-api03-abcdefghij0123456789 done"),
            "export KEY=[REDACTED:api-key] done"
        );
        assert_eq!(redact("token ghp_abcdefghijklmnopqrst1234"), "token [REDACTED:github-token]");
        assert_eq!(
            redact("pat github_pat_11ABCDEFG_abcdefghijklmnop"),
            "pat [REDACTED:github-token]"
        );
        assert_eq!(redact("gho_abcdefghijklmnopqrstu"), "[REDACTED:github-token]");
        assert_eq!(redact("aws AKIAIOSFODNN7EXAMPLE end"), "aws [REDACTED:aws-key] end");
        assert_eq!(redact("xoxb-123456789012-abcdef"), "[REDACTED:slack-token]");
        assert_eq!(redact("xoxp-1111-2222-3333-abcd"), "[REDACTED:slack-token]");
        assert_eq!(redact("xoxa-2-511111111-31111111111-abcd"), "[REDACTED:slack-token]");
        assert_eq!(redact("xapp-1-A0123ABCDEF-123456-abcdef"), "[REDACTED:slack-token]");
    }

    #[test]
    fn redacts_pem_blocks_including_the_body() {
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA7bq\nsecretlines\n-----END RSA PRIVATE KEY-----";
        assert_eq!(
            redact(&format!("before\n{pem}\nafter")),
            "before\n[REDACTED:private-key]\nafter"
        );
        // Unterminated block redacts to the end of the chunk.
        assert_eq!(
            redact("x\n-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg"),
            "x\n[REDACTED:private-key]"
        );
    }

    #[test]
    fn redacts_any_pem_block_not_just_private_keys() {
        let cert = "-----BEGIN CERTIFICATE-----\nMIIDdzCCAl+gAwIBAgIEbGRkbjANBgkq\nchainlines\n-----END CERTIFICATE-----";
        assert_eq!(
            redact(&format!("before\n{cert}\nafter")),
            "before\n[REDACTED:pem-block]\nafter"
        );
        // Unterminated non-key blocks redact to the end too, and stay idempotent.
        let once = redact("x\n-----BEGIN CERTIFICATE REQUEST-----\nMIICijCCAXIC");
        assert_eq!(once, "x\n[REDACTED:pem-block]");
        assert_eq!(redact(&once), once);
    }

    #[test]
    fn redacts_jwts() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N";
        assert_eq!(
            redact(&format!("Authorization: Bearer {jwt}")),
            "Authorization: Bearer [REDACTED:jwt]"
        );
    }

    #[test]
    fn leaves_ordinary_output_alone() {
        let s = "npm install done in 3s, wrote src/lib/skill.ts (sk-etch is not a key)";
        assert_eq!(redact(s), s);
    }

    #[test]
    fn is_idempotent() {
        let once = redact("key sk-abcdefghijklmnop1234");
        assert_eq!(redact(&once), once);
        let pem_once = redact("before\n-----BEGIN PRIVATE KEY-----\nxyz\n-----END PRIVATE KEY-----\nafter");
        assert_eq!(redact(&pem_once), pem_once);
    }

    #[test]
    fn redacts_redact_ts_prefixes_with_labels() {
        assert_eq!(
            redact("HF_TOKEN=hf_abcdefghijklmnopqrstuvwx"),
            "HF_TOKEN=[REDACTED:hf-token]"
        );
        assert_eq!(
            redact("GITLAB_TOKEN=glpat-abcdefghijklmnopqrstuvwx"),
            "GITLAB_TOKEN=[REDACTED:gitlab-token]"
        );
        assert_eq!(
            redact("shopify shpat_abcdefghijklmnopqrstuvwx"),
            "shopify [REDACTED:shopify-token]"
        );
        assert_eq!(
            redact("sk_live_abcdefghijklmnop1234"),
            "[REDACTED:api-key]"
        );
        assert_eq!(
            redact("token 1234567890:AAEabcdefghijklmnopqrstuvwxyz0123456789"),
            "token [REDACTED:bot-token]"
        );
        assert_eq!(
            redact("square sq0atp-abcdefghijklmnop1234"),
            "square [REDACTED:square-token]"
        );
    }

    #[test]
    fn redacts_name_value_assignments() {
        assert_eq!(
            redact("export MY_SECRET=letmein1234567 && echo ok"),
            "export MY_SECRET=[REDACTED:secret] && echo ok"
        );
        // Short values are left alone (could be a normal word).
        assert_eq!(redact("export TOKEN=abc && echo ok"), "export TOKEN=abc && echo ok");
    }

    #[test]
    fn redacts_url_credentials_keeping_scheme_user_host() {
        assert_eq!(
            redact("psql postgres://alice:supersecretpw@db.internal:5432/app"),
            "psql postgres://alice:[REDACTED:secret]@db.internal:5432/app"
        );
    }

    #[test]
    fn redacts_long_random_looking_tokens() {
        assert_eq!(
            redact("Bearer AbcdefghijKlmnop12345678 x"),
            "Bearer [REDACTED:secret] x"
        );
        // A git sha is single-case hex and must survive.
        assert_eq!(
            redact("commit 966845d6c4a1e2b3a1b2c3d4e5f6a7b8c9d0e1f2"),
            "commit 966845d6c4a1e2b3a1b2c3d4e5f6a7b8c9d0e1f2"
        );
    }
}
