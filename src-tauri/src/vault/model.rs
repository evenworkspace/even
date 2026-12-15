//! What the Assistant Vault holds, and the views of it that may leave Even.
//!
//! Every secret-bearing type here (`Card`, `TotpItem`) has a matching public
//! view (`CardView`, `TotpView`) that is the ONLY shape any agent, the bridge,
//! the audit ledger or the UI list ever sees. The views are built by explicit
//! field copies, never by serializing the secret type, so a new secret field
//! cannot leak by accident: it has to be added to a view on purpose.

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

// ---------------------------------------------------------------- cards

/// Card network, detected from the number (IIN ranges).
pub fn brand_of(digits: &str) -> &'static str {
    let d = digits.as_bytes();
    let n = |len: usize| -> u32 {
        digits.get(..len).and_then(|s| s.parse().ok()).unwrap_or(0)
    };
    if d.is_empty() {
        return "unknown";
    }
    if d[0] == b'4' {
        return "visa";
    }
    let two = n(2);
    let four = n(4);
    let six = n(6);
    if (51..=55).contains(&two) || (2221..=2720).contains(&four) {
        return "mastercard";
    }
    if two == 34 || two == 37 {
        return "amex";
    }
    if four == 6011 || two == 65 || (644..=649).contains(&n(3)) || (622126..=622925).contains(&six) {
        return "discover";
    }
    if (3528..=3589).contains(&four) {
        return "jcb";
    }
    if two == 36 || two == 38 || two == 39 || (300..=305).contains(&n(3)) {
        return "diners";
    }
    if two == 62 {
        return "unionpay";
    }
    if two == 50 || (56..=69).contains(&two) {
        return "maestro";
    }
    "unknown"
}

/// Brand display name.
pub fn brand_label(brand: &str) -> &'static str {
    match brand {
        "visa" => "Visa",
        "mastercard" => "Mastercard",
        "amex" => "American Express",
        "discover" => "Discover",
        "jcb" => "JCB",
        "diners" => "Diners Club",
        "unionpay" => "UnionPay",
        "maestro" => "Maestro",
        _ => "Card",
    }
}

/// Luhn check over a digits-only string.
pub fn luhn_ok(digits: &str) -> bool {
    if digits.len() < 12 || digits.len() > 19 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    for (i, b) in digits.bytes().rev().enumerate() {
        let mut v = (b - b'0') as u32;
        if i % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum % 10 == 0
}

/// Digits only.
pub fn digits_of(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// How a card number is commonly displayed: the forms a page might echo it
/// in. All of them are armed for redaction once the number is released.
pub fn number_variants(digits: &str) -> Vec<String> {
    let mut out = vec![digits.to_string()];
    let groups: Vec<usize> = if digits.len() == 15 { vec![4, 6, 5] } else { vec![4; digits.len().div_ceil(4)] };
    let mut parts = Vec::new();
    let mut at = 0;
    for g in groups {
        let end = (at + g).min(digits.len());
        if at < end {
            parts.push(&digits[at..end]);
        }
        at = end;
    }
    out.push(parts.join(" "));
    out.push(parts.join("-"));
    out.dedup();
    out
}

/// A street address (billing address of a card, or an identity's address).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Zeroize)]
#[serde(rename_all = "camelCase", default)]
pub struct Address {
    pub line1: String,
    pub line2: String,
    pub city: String,
    pub region: String,
    pub postal: String,
    /// ISO 3166-1 alpha-2 when known ("US", "KE").
    pub country: String,
}

/// Per-card limits, set only by the user in the Vault screen. Amounts are in
/// minor units of `currency` (cents for USD).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Limits {
    /// Sites (registrable domains or hosts, e.g. "amazon.com") this card may
    /// be used on. Empty = any site (every use still needs approval).
    pub allowed_sites: Vec<String>,
    /// Largest single use, in minor units. None = no per-use cap.
    pub max_per_use: Option<u64>,
    /// Largest total per calendar month, in minor units. None = no cap.
    pub monthly_cap: Option<u64>,
    /// Currency the caps are in (ISO 4217, upper case). Required for caps.
    pub currency: String,
    /// A single-use card: refused after its first approved fill.
    pub one_time: bool,
    /// Ask on every use (the default). When false, a use inside the allowed
    /// sites AND under the per-use cap goes through without a prompt; both
    /// must be set, otherwise Even still asks.
    pub always_ask: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            allowed_sites: Vec::new(),
            max_per_use: None,
            monthly_cap: None,
            currency: String::new(),
            one_time: false,
            always_ask: true,
        }
    }
}

/// Spend Even tracks to enforce the monthly cap and one-time use. Nothing
/// else about past uses is kept here (the audit ledger has the history).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Usage {
    /// "YYYY-MM" the `spent` total belongs to.
    pub month: String,
    pub spent: u64,
    /// A one-time card has been used.
    pub used: bool,
}

/// A payment card. Secret fields are wiped from memory on drop.
#[derive(Default, Clone, Debug, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    #[zeroize(skip)]
    pub id: String,
    #[zeroize(skip)]
    pub label: String,
    pub number: String,
    #[zeroize(skip)]
    pub exp_month: u8,
    #[zeroize(skip)]
    pub exp_year: u16,
    pub cvc: String,
    pub name: String,
    #[serde(default)]
    pub billing: Address,
    #[serde(default)]
    #[zeroize(skip)]
    pub limits: Limits,
    #[serde(default)]
    #[zeroize(skip)]
    pub usage: Usage,
    #[serde(default)]
    #[zeroize(skip)]
    pub created_ms: i64,
    /// The vault file was replaced by an older copy, so this card's limits and
    /// spending may be out of date. Agents cannot use it until the user saves
    /// its limits again.
    #[serde(default)]
    #[zeroize(skip)]
    pub recheck: bool,
}

impl Card {
    pub fn last4(&self) -> String {
        let n = self.number.len();
        self.number.get(n.saturating_sub(4)..).unwrap_or("").to_string()
    }
    pub fn brand(&self) -> &'static str {
        brand_of(&self.number)
    }
    /// "Visa •••• 4242 (Work card)"
    pub fn display(&self) -> String {
        format!("{} \u{2022}\u{2022}\u{2022}\u{2022} {}", brand_label(self.brand()), self.last4())
    }
    pub fn expired(&self, year: u16, month: u8) -> bool {
        (self.exp_year, self.exp_month) < (year, month)
    }
    pub fn view(&self) -> CardView {
        CardView {
            id: self.id.clone(),
            label: self.label.clone(),
            brand: self.brand().to_string(),
            last4: self.last4(),
            exp_month: self.exp_month,
            exp_year: self.exp_year,
            limits: self.limits.clone(),
            used: self.usage.used,
            month_spent: self.usage.spent,
            month: self.usage.month.clone(),
            recheck: self.recheck,
        }
    }
}

/// The only shape of a card that leaves the vault: no number, no CVC, no
/// cardholder name, no billing address.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CardView {
    pub id: String,
    pub label: String,
    pub brand: String,
    pub last4: String,
    pub exp_month: u8,
    pub exp_year: u16,
    pub limits: Limits,
    pub used: bool,
    pub month_spent: u64,
    pub month: String,
    pub recheck: bool,
}

// ---------------------------------------------------------------- TOTP

#[derive(Clone, Debug, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase")]
pub struct TotpItem {
    #[zeroize(skip)]
    pub id: String,
    #[zeroize(skip)]
    pub label: String,
    #[zeroize(skip)]
    pub issuer: String,
    #[zeroize(skip)]
    pub account: String,
    /// Raw seed bytes.
    pub secret: Vec<u8>,
    #[zeroize(skip)]
    pub digits: u8,
    #[zeroize(skip)]
    pub period: u32,
    /// "SHA1" | "SHA256" | "SHA512"
    #[zeroize(skip)]
    pub algorithm: String,
    /// Sites the code may be filled on. Defaults to the issuer's domain when
    /// the user gives one; a fill on any other site is refused.
    #[serde(default)]
    #[zeroize(skip)]
    pub sites: Vec<String>,
    #[serde(default)]
    #[zeroize(skip)]
    pub created_ms: i64,
}

impl TotpItem {
    pub fn view(&self) -> TotpView {
        TotpView {
            id: self.id.clone(),
            label: self.label.clone(),
            issuer: self.issuer.clone(),
            account: self.account.clone(),
            digits: self.digits,
            period: self.period,
            sites: self.sites.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TotpView {
    pub id: String,
    pub label: String,
    pub issuer: String,
    pub account: String,
    pub digits: u8,
    pub period: u32,
    pub sites: Vec<String>,
}

// ---------------------------------------------------------------- identity

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Identity {
    pub id: String,
    pub label: String,
    pub given_name: String,
    pub family_name: String,
    pub email: String,
    pub phone: String,
    pub address: Address,
    /// Sites the user allowed this identity on without asking ("Always").
    pub sites: Vec<String>,
    pub created_ms: i64,
}

impl Identity {
    pub fn view(&self) -> IdentityView {
        IdentityView {
            id: self.id.clone(),
            label: self.label.clone(),
            fields: self.present_fields(),
            sites: self.sites.clone(),
        }
    }
    /// Which identity fields are set (names of fields, never values).
    pub fn present_fields(&self) -> Vec<String> {
        let a = &self.address;
        [
            ("givenName", &self.given_name),
            ("familyName", &self.family_name),
            ("email", &self.email),
            ("phone", &self.phone),
            ("address1", &a.line1),
            ("address2", &a.line2),
            ("city", &a.city),
            ("region", &a.region),
            ("postal", &a.postal),
            ("country", &a.country),
        ]
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, _)| k.to_string())
        .collect()
    }
}

/// The agent-facing view of an identity: its label and which fields it can
/// fill, never the values.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IdentityView {
    pub id: String,
    pub label: String,
    pub fields: Vec<String>,
    pub sites: Vec<String>,
}

// ---------------------------------------------------------------- the vault

/// Everything stored, encrypted at rest as one AEAD blob.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VaultData {
    pub version: u32,
    pub cards: Vec<Card>,
    pub totp: Vec<TotpItem>,
    pub identities: Vec<Identity>,
    /// Hosts each brokered API key may be sent to (secret_guard.rs). Kept
    /// here, inside the encrypted vault, so an agent with a shell cannot
    /// widen a key's reach by editing a plain file.
    pub secret_hosts: std::collections::BTreeMap<String, SecretHosts>,
    /// Linux with a Secret Service but no polkit: the Even passphrase that
    /// unlocks the Vault screen, as an argon2id-wrapped check value.
    pub unlock_verifier: Option<String>,
    /// API keys the OS keychain refused (connect_vault falls back here, never
    /// to a plain file). Brokered like the rest: agents never get the value.
    pub api_keys: Vec<ApiKeyItem>,
    /// Phones and chats allowed to answer card, vault, key and helper-access
    /// approvals (approvers.rs), as fingerprints.
    pub approvers: Vec<String>,
    /// Goes up by one with every save. The newest number is also kept, sealed,
    /// in the OS credential store, so an older copy of the file is noticed.
    pub rev: u64,
    /// `load` found an older copy (not saved).
    #[serde(skip)]
    pub restored: bool,
}

impl VaultData {
    /// This is an older copy of the vault: spending, one-time use, limits,
    /// trusted phones and host lists may all be out of date. Cards wait for
    /// the user, phones are asked again, and API keys ask per host again.
    pub fn mark_restored(&mut self) {
        self.restored = true;
        for c in &mut self.cards {
            c.recheck = true;
        }
        self.approvers.clear();
        self.secret_hosts.retain(|_, h| h.strict);
    }
}

/// One API key held inside the encrypted vault. The value is wiped on drop.
#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyItem {
    #[zeroize(skip)]
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for ApiKeyItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ApiKeyItem({}, [secret])", self.name)
    }
}

/// Where one API key may go. `strict`: refuse any other host without asking.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SecretHosts {
    pub hosts: Vec<String>,
    pub strict: bool,
}

// ---------------------------------------------------------------- money

/// Minor-unit exponent for an ISO 4217 currency.
pub fn currency_exponent(cur: &str) -> u32 {
    match cur {
        "JPY" | "KRW" | "VND" | "CLP" | "ISK" | "UGX" | "XAF" | "XOF" | "PYG" | "RWF" | "KMF" | "GNF" | "VUV" | "XPF" | "DJF" | "BIF" => 0,
        "BHD" | "KWD" | "OMR" | "JOD" | "TND" | "LYD" | "IQD" => 3,
        _ => 2,
    }
}

/// A currency code: three ASCII letters, upper-cased.
pub fn norm_currency(cur: &str) -> Option<String> {
    let c = cur.trim().to_ascii_uppercase();
    (c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase())).then_some(c)
}

/// Parse "49.99" / "1,234.50" / 49.99 into minor units of `cur`. Refuses
/// negatives, more decimals than the currency has, and absurd values.
pub fn parse_amount(raw: &str, cur: &str) -> Option<u64> {
    let s: String = raw.trim().chars().filter(|c| *c != ',' && *c != '_' && *c != ' ').collect();
    if s.is_empty() || s.starts_with('-') || s.starts_with('+') {
        return None;
    }
    let exp = currency_exponent(cur) as usize;
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s.as_str(), ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // "49.990" is fine; "49.999" in USD is not a real amount.
    let frac_trim = frac.trim_end_matches('0');
    if frac_trim.len() > exp {
        return None;
    }
    let w: u64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
    let mut f = frac_trim.to_string();
    while f.len() < exp {
        f.push('0');
    }
    let f: u64 = if f.is_empty() { 0 } else { f.parse().ok()? };
    let v = w.checked_mul(10u64.pow(exp as u32))?.checked_add(f)?;
    // Ten million in major units is far past any purchase an agent should make.
    (v <= 10_000_000u64.checked_mul(10u64.pow(exp as u32))?).then_some(v)
}

/// "49.99 USD"
pub fn format_amount(minor: u64, cur: &str) -> String {
    let exp = currency_exponent(cur);
    if exp == 0 {
        return format!("{minor} {cur}");
    }
    let p = 10u64.pow(exp);
    format!("{}.{:0width$} {cur}", minor / p, minor % p, width = exp as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luhn_and_brands() {
        assert!(luhn_ok("4242424242424242"));
        assert!(!luhn_ok("4242424242424241"));
        assert!(luhn_ok("378282246310005"));
        assert!(luhn_ok("5555555555554444"));
        assert!(!luhn_ok("42424242"));
        assert!(!luhn_ok("4242a24242424242"));
        assert_eq!(brand_of("4242424242424242"), "visa");
        assert_eq!(brand_of("5555555555554444"), "mastercard");
        assert_eq!(brand_of("2223003122003222"), "mastercard");
        assert_eq!(brand_of("378282246310005"), "amex");
        assert_eq!(brand_of("6011111111111117"), "discover");
        assert_eq!(brand_of("3566002020360505"), "jcb");
        assert_eq!(brand_of("36227206271667"), "diners");
    }

    #[test]
    fn number_variants_cover_common_display_forms() {
        let v = number_variants("4242424242424242");
        assert!(v.contains(&"4242 4242 4242 4242".to_string()));
        assert!(v.contains(&"4242-4242-4242-4242".to_string()));
        let a = number_variants("378282246310005");
        assert!(a.contains(&"3782 822463 10005".to_string()));
    }

    #[test]
    fn amounts_parse_strictly() {
        assert_eq!(parse_amount("49.99", "USD"), Some(4999));
        assert_eq!(parse_amount("1,234.5", "USD"), Some(123450));
        assert_eq!(parse_amount("12", "USD"), Some(1200));
        assert_eq!(parse_amount("49.990", "USD"), Some(4999));
        assert_eq!(parse_amount("49.999", "USD"), None);
        assert_eq!(parse_amount("-5", "USD"), None);
        assert_eq!(parse_amount("abc", "USD"), None);
        assert_eq!(parse_amount("1500", "JPY"), Some(1500));
        assert_eq!(parse_amount("1500.5", "JPY"), None);
        assert_eq!(parse_amount("99999999999", "USD"), None);
        assert_eq!(format_amount(4999, "USD"), "49.99 USD");
        assert_eq!(format_amount(1500, "JPY"), "1500 JPY");
    }

    #[test]
    fn card_view_carries_no_secret_field() {
        let c = Card {
            id: "c1".into(),
            label: "Work".into(),
            number: "4242424242424242".into(),
            exp_month: 12,
            exp_year: 2034,
            cvc: "987".into(),
            name: "Ada Tester".into(),
            billing: Address { line1: "1 Test Way".into(), postal: "94016".into(), ..Default::default() },
            limits: Limits::default(),
            usage: Usage::default(),
            created_ms: 0, recheck: false,
        };
        let v = serde_json::to_string(&c.view()).unwrap();
        assert!(!v.contains("4242424242424242"));
        assert!(!v.contains("987"));
        assert!(!v.contains("Ada Tester"));
        assert!(!v.contains("1 Test Way"));
        assert!(v.contains("\"last4\":\"4242\""));
        assert_eq!(c.display(), "Visa \u{2022}\u{2022}\u{2022}\u{2022} 4242");
    }
}
