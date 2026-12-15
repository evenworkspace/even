//! TOTP (RFC 6238) codes and `otpauth://totp/...` URIs (Google Authenticator
//! key-uri format). Codes are computed here and go only into a page; they are
//! never returned to an agent.

use hmac::{Hmac, Mac};

/// RFC 4648 base32 (no padding needed, case and spaces ignored).
pub fn base32_decode(s: &str) -> Option<Vec<u8>> {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut bits: u64 = 0;
    let mut nbits = 0u32;
    let mut out = Vec::new();
    for c in s.chars() {
        if c == '=' || c == ' ' || c == '-' {
            continue;
        }
        let up = c.to_ascii_uppercase() as u8;
        let v = ALPHA.iter().position(|&a| a == up)? as u64;
        bits = (bits << 5) | v;
        nbits += 5;
        if nbits >= 8 {
            nbits -= 8;
            out.push((bits >> nbits) as u8);
            bits &= (1u64 << nbits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn hmac_digest(alg: &str, key: &[u8], msg: &[u8]) -> Vec<u8> {
    match alg {
        "SHA256" => {
            let mut m = Hmac::<sha2::Sha256>::new_from_slice(key).expect("hmac key");
            m.update(msg);
            m.finalize().into_bytes().to_vec()
        }
        "SHA512" => {
            let mut m = Hmac::<sha2::Sha512>::new_from_slice(key).expect("hmac key");
            m.update(msg);
            m.finalize().into_bytes().to_vec()
        }
        _ => {
            let mut m = Hmac::<sha1::Sha1>::new_from_slice(key).expect("hmac key");
            m.update(msg);
            m.finalize().into_bytes().to_vec()
        }
    }
}

/// The code for `unix_secs`.
pub fn code(secret: &[u8], unix_secs: u64, period: u32, digits: u8, alg: &str) -> String {
    let counter = unix_secs / period.max(1) as u64;
    let h = hmac_digest(alg, secret, &counter.to_be_bytes());
    let off = (h[h.len() - 1] & 0x0f) as usize;
    let bin = ((h[off] as u32 & 0x7f) << 24)
        | ((h[off + 1] as u32) << 16)
        | ((h[off + 2] as u32) << 8)
        | (h[off + 3] as u32);
    let d = digits.clamp(6, 8) as u32;
    format!("{:0width$}", bin % 10u32.pow(d), width = d as usize)
}

/// Parsed `otpauth://totp/Issuer:account?secret=...&issuer=...`.
#[derive(Debug, PartialEq)]
pub struct OtpAuth {
    pub issuer: String,
    pub account: String,
    pub secret: Vec<u8>,
    pub digits: u8,
    pub period: u32,
    pub algorithm: String,
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse an otpauth URI, or a bare base32 secret (as many sites show it).
/// HOTP (counter-based) URIs are refused: a counter cannot be kept in step.
pub fn parse(input: &str) -> Result<OtpAuth, String> {
    let t = input.trim();
    if !t.to_ascii_lowercase().starts_with("otpauth://") {
        let secret = base32_decode(t).ok_or("that is not an otpauth:// link or a base32 setup key")?;
        if secret.len() < 10 {
            return Err("that setup key is too short".into());
        }
        return Ok(OtpAuth { issuer: String::new(), account: String::new(), secret, digits: 6, period: 30, algorithm: "SHA1".into() });
    }
    let rest = &t["otpauth://".len()..];
    let (kind, rest) = rest.split_once('/').ok_or("malformed otpauth link")?;
    if !kind.eq_ignore_ascii_case("totp") {
        return Err("only time-based (TOTP) codes are supported".into());
    }
    let (label, query) = rest.split_once('?').unwrap_or((rest, ""));
    let label = pct_decode(label);
    let (mut issuer, account) = match label.split_once(':') {
        Some((i, a)) => (i.trim().to_string(), a.trim().to_string()),
        None => (String::new(), label.trim().to_string()),
    };
    let mut secret = None;
    let (mut digits, mut period, mut algorithm) = (6u8, 30u32, "SHA1".to_string());
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = pct_decode(v);
        match k.to_ascii_lowercase().as_str() {
            "secret" => secret = base32_decode(&v),
            "issuer" if !v.trim().is_empty() => issuer = v.trim().to_string(),
            "digits" => digits = v.parse().map_err(|_| "bad digits")?,
            "period" => period = v.parse().map_err(|_| "bad period")?,
            "algorithm" => algorithm = v.to_ascii_uppercase(),
            _ => {}
        }
    }
    let secret = secret.ok_or("the link has no valid secret")?;
    if secret.len() < 10 {
        return Err("the secret in that link is too short".into());
    }
    if !(6..=8).contains(&digits) {
        return Err("codes must be 6 to 8 digits".into());
    }
    if !(15..=120).contains(&period) {
        return Err("unsupported code period".into());
    }
    if !["SHA1", "SHA256", "SHA512"].contains(&algorithm.as_str()) {
        return Err("unsupported algorithm".into());
    }
    Ok(OtpAuth { issuer, account, secret, digits, period, algorithm })
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6238 Appendix B test vectors (8 digits).
    #[test]
    fn rfc6238_vectors() {
        let k1 = b"12345678901234567890";
        let k256 = b"12345678901234567890123456789012";
        let k512 = b"1234567890123456789012345678901234567890123456789012345678901234";
        assert_eq!(code(k1, 59, 30, 8, "SHA1"), "94287082");
        assert_eq!(code(k256, 59, 30, 8, "SHA256"), "46119246");
        assert_eq!(code(k512, 59, 30, 8, "SHA512"), "90693936");
        assert_eq!(code(k1, 1111111109, 30, 8, "SHA1"), "07081804");
        assert_eq!(code(k1, 20000000000, 30, 8, "SHA1"), "65353130");
    }

    #[test]
    fn parses_otpauth_links_and_bare_keys() {
        let p = parse("otpauth://totp/ACME%20Co:ada@example.com?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=ACME%20Co&digits=6&period=30").unwrap();
        assert_eq!(p.issuer, "ACME Co");
        assert_eq!(p.account, "ada@example.com");
        assert_eq!(p.secret, b"12345678901234567890");
        let bare = parse("gezd gnbv gy3t qojq gezd gnbv gy3t qojq").unwrap();
        assert_eq!(bare.secret, b"12345678901234567890");
        assert!(parse("otpauth://hotp/x?secret=GEZDGNBVGY3TQOJQ").is_err());
        assert!(parse("otpauth://totp/x?secret=").is_err());
        assert!(parse("hello world").is_err());
    }
}
