//! Pure decisions for the Assistant Vault: which frames of a page may receive
//! card data, whether a use fits the limits the user set, and what the
//! approval prompt says. No webview, keychain or AppHandle here, so every
//! rule is unit-tested.
//!
//! Origins never come from the page: they are the browser's word on macOS and
//! Windows, and Even's isolated script's on Linux (see fill.rs). Ancestor chains come from `location.ancestorOrigins` read inside
//! Even's isolated content world, where page scripts cannot redefine it.

use super::model::{format_amount, Card};

/// A parsed web origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
}

impl Origin {
    pub fn parse(s: &str) -> Option<Origin> {
        let s = s.trim();
        let (scheme, rest) = s.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return None;
        }
        let hostport = rest.split(['/', '?', '#']).next()?;
        if hostport.is_empty() || hostport.contains('@') {
            return None;
        }
        let (host, port) = if let Some(h) = hostport.strip_prefix('[') {
            let (h, after) = h.split_once(']')?;
            let port = after.strip_prefix(':').map(|p| p.parse().ok()).unwrap_or(Some(0));
            (format!("[{h}]"), port.filter(|p| *p != 0))
        } else {
            match hostport.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), Some(p.parse::<u16>().ok()?)),
                None => (hostport.to_string(), None),
            }
        };
        let host = host.to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        Some(Origin { scheme, host, port })
    }

    pub fn loopback(&self) -> bool {
        self.host == "localhost" || self.host == "127.0.0.1" || self.host == "[::1]"
    }

    /// https, or plain http on this machine (a local test checkout).
    pub fn secure(&self) -> bool {
        self.scheme == "https" || (self.scheme == "http" && self.loopback())
    }

    pub fn site(&self) -> String {
        crate::browser_import::reg_domain(&self.host)
    }

    pub fn display(&self) -> String {
        match self.port {
            Some(p) => format!("{}://{}:{p}", self.scheme, self.host),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }
}

/// Payment providers whose hosted card fields live in their own iframes.
/// A card frame from one of these hosts (https only) may receive the number
/// and CVC inside a merchant's page. Exact hosts only, each from the
/// provider's own documentation or the script it gives merchants. A provider
/// that is not here is not refused for good: see [`unknown_frame`].
const PSP_HOSTS: &[&str] = &[
    "js.stripe.com", "checkout.stripe.com", "m.stripe.network",
    "checkoutshopper-live.adyen.com", "checkoutshopper-test.adyen.com", "checkoutshopper-live-us.adyen.com",
    "checkoutshopper-live-au.adyen.com", "checkoutshopper-live-apse.adyen.com", "checkoutshopper-live-in.adyen.com",
    "assets.braintreegateway.com", "payments.braintree-api.com",
    "js.checkout.com", "checkout-web-components.checkout.com", "devices.checkout.com",
    "web.squarecdn.com", "sandbox.web.squarecdn.com", "pci-connect.squareup.com", "pci-connect.squareupsandbox.com",
    "api.recurly.com", "js.chargebee.com", "js.mollie.com", "secure.paddle.com", "buy.paddle.com",
    "checkout.pci.shopifyinc.com", "core.spreedly.com", "js.verygoodvault.com", "js.verygoodproxy.com",
    "pay.bluesnap.com", "flex.cybersource.com", "testflex.cybersource.com",
    "secure.worldpay.com", "payments.worldpay.com", "js.authorize.net", "jstest.authorize.net",
    "hpp.globalpay.com", "js.globalpay.com", "secure.payu.com", "js.paystack.co", "checkout.paystack.com",
    "checkout.flutterwave.com", "js.squareup.com", "www.paypal.com", "www.sandbox.paypal.com",
    "js.braintreegateway.com", "hostedfields.paypal.com", "c.paypal.com",
    // Klarna: card frames named by https://x.klarnacdn.net/kp/lib/v1/api.js; frame-src in
    // https://docs.klarna.com/klarna-payments/integrate-with-klarna-payments/step-2-checkout
    "cards.klarna.com", "cards-oc.klarna.com", "cards.playground.klarna.com", "cards-oc.playground.klarna.com",
    "js.klarna.com", "js.playground.klarna.com",
    // dLocal Smart Fields: https://docs.dlocal.com/docs/set-up-smart-fields
    "js.dlocal.com", "js-sandbox.dlocal.com",
    // Rapyd: https://docs.rapyd.net/en/checkout-toolkit-integration.html and the toolkit's own script
    "checkouttoolkit.rapyd.net", "sandboxcheckouttoolkit.rapyd.net", "checkout.rapyd.net", "sandboxcheckout.rapyd.net",
    "toolkit.rapyd.net", "sandboxtoolkit.rapyd.net",
    // Pesapal: https://developer.pesapal.com/how-to-integrate/e-commerce/api-30-json/submitorderrequest
    // gives both addresses for this request, live and sandbox. Its sample answer (sandbox) puts the
    // payment page, redirect_url, on the same host as the request.
    "pay.pesapal.com", "cybqa.pesapal.com",
    // Interswitch Webpay: https://docs.interswitchgroup.com/docs/web-checkout (inline-checkout.js frames its own host)
    "newwebpay.interswitchng.com", "newwebpay.qa.interswitchng.com", "newwebpay-sandbox.interswitchng.com", "webpay.interswitchng.com",
    // Razorpay: https://razorpay.com/docs/payments/payment-gateway/web-integration/ (checkout.js frames api.razorpay.com)
    "api.razorpay.com", "checkout.razorpay.com",
    // Nuvei (SafeCharge) Web SDK fields: https://docs.nuvei.com/documentation/accept-payment/web-sdk/
    "cdn.safecharge.com", "secure.safecharge.com", "ppp-test.safecharge.com",
    // Moneris Hosted Tokenization: https://developer.moneris.com/hosted-solutions/docs/setup-guide-tokenization
    "www3.moneris.com", "esqa.moneris.com",
    // Zuora Payment Pages: https://docs.zuora.com (HostedPageLite.do addresses)
    "www.zuora.com", "na.zuora.com", "sandbox.na.zuora.com",
    // Primer: https://primer.io/docs/checkout/advanced/content-security-policy
    "sdk.primer.io",
    // Basis Theory Elements: https://developers.basistheory.com (js.basistheory.com/hosted-elements)
    "js.basistheory.com", "elements.basistheory.com",
    // Evervault: the frames its browser SDK (https://js.evervault.com/v2) opens
    "ui-components.evervault.com", "inputs.evervault.com",
    // TokenEx iFrame: https://docs.tokenex.com (htp = hosted tokenization page)
    "htp.tokenex.com", "test-htp.tokenex.com", "eu1-htp.tokenex.com",
    // PayU Secure Forms: https://developers.payu.com/europe/docs/card-tokenization/secure-form/ (live host is above)
    "secure.snd.payu.com",
    // Microsoft's own payment page (signup.azure.com) and Elavon Converge are
    // not here: no document or script of theirs names a frame host.
];

pub fn is_psp(o: &Origin) -> bool {
    o.scheme == "https" && PSP_HOSTS.contains(&o.host.as_str())
}

/// Same site as the top page, by scheme + registrable domain (Public Suffix
/// List, sites.rs). On shared hosting only the exact host counts.
pub fn same_site(top: &Origin, o: &Origin) -> bool {
    if top.scheme != o.scheme {
        return false;
    }
    if top.host == o.host {
        return true;
    }
    !crate::sites::on_shared_hosting(&top.host) && crate::sites::same_owner(&top.host, &o.host)
}

/// Normalize a user-typed site ("https://www.Amazon.com/x" -> "amazon.com",
/// "shop.example.com" stays as typed). "www." is dropped.
pub fn norm_site(s: &str) -> String {
    let s = s.trim().to_ascii_lowercase();
    let s = s.split_once("://").map(|(_, r)| r.to_string()).unwrap_or(s);
    let s = s.split(['/', '?', '#']).next().unwrap_or("").to_string();
    let s = s.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map(|(h, _)| h.to_string()).unwrap_or(s);
    s.strip_prefix("www.").map(String::from).unwrap_or(s)
}

/// [`norm_site`] for a site the user or an agent wants to SAVE: refuses a
/// public suffix, which would stand for every site under it.
pub fn site_to_save(s: &str) -> Result<String, String> {
    let n = norm_site(s);
    if crate::sites::is_public_suffix(&n) {
        return Err(format!("{n} is shared by many sites; enter the full name, like example.{n}"));
    }
    Ok(n)
}

/// `host` is one of `sites` or a subdomain of one. A site that is itself a
/// public suffix ("co.ke", "github.io"), as older versions could store, is
/// not one owner's and matches nothing. The stored list keeps it: dropping it
/// could leave a card's list empty, which means "any site".
pub fn host_in(host: &str, sites: &[String]) -> bool {
    let h = host.to_ascii_lowercase();
    sites.iter().map(|s| norm_site(s)).filter(|s| !s.is_empty() && !crate::sites::is_public_suffix(s)).any(|s| h == s || h.ends_with(&format!(".{s}")))
}

/// What Even's isolated script reported about one frame (plus the origin
/// WebKit attached to the report).
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Frame {
    pub doc: String,
    pub origin: String,
    pub main: bool,
    pub ancestors: Vec<String>,
    /// Field kinds present and fillable (visible, enabled): "number", "csc",
    /// "exp", "expMonth", "expYear", "name", "postal", "otp", ...
    pub kinds: Vec<String>,
    /// Card kinds this frame has but shows only later (hidden or disabled now).
    pub later: Vec<String>,
    /// The number field here has an expiry or security code of its own.
    pub whole: bool,
    /// Two number fields here could be the one. Then neither is in `kinds`.
    pub unclear: bool,
    /// Main frame only: short texts near "total" that look like amounts.
    pub totals: Vec<String>,
}

/// Card kinds that make a frame a card frame.
pub const CARD_SECRET_KINDS: &[&str] = &["number", "csc"];
pub const CARD_KINDS: &[&str] = &["number", "csc", "exp", "expMonth", "expYear", "name"];
pub const BILLING_KINDS: &[&str] = &["postal", "address1", "address2", "city", "region", "country"];

/// May this frame receive card data on a page whose top origin is `top`?
/// Trusted = the top origin itself, the same (non-shared) site, a known
/// payment provider, or a site the user listed for this card. Every ancestor
/// must be trusted too, and the chain must end at the top page.
pub fn frame_trust(top: &Origin, f: &Frame, allowed_sites: &[String]) -> Result<(), String> {
    trust(top, f, allowed_sites, None)
}

/// [`frame_trust`], with one more origin the user approved for this one fill.
fn trust(top: &Origin, f: &Frame, allowed_sites: &[String], once: Option<&Origin>) -> Result<(), String> {
    let o = Origin::parse(&f.origin).ok_or_else(|| format!("a frame with an opaque origin ({})", f.origin))?;
    let trusted = |o: &Origin| -> bool {
        o.secure() && (*o == *top || same_site(top, o) || is_psp(o) || host_in(&o.host, allowed_sites) || Some(o) == once)
    };
    if f.main {
        return if o == *top { Ok(()) } else { Err("the page changed".into()) };
    }
    if !trusted(&o) {
        return Err(format!("{} is not this site or a known payment provider", o.display()));
    }
    if f.ancestors.is_empty() {
        return Err(format!("{} did not report where it is embedded", o.display()));
    }
    match f.ancestors.last().and_then(|a| Origin::parse(a)) {
        Some(last) if last == *top => {}
        _ => return Err(format!("{} is not embedded in this page", o.display())),
    }
    for a in &f.ancestors {
        match Origin::parse(a) {
            Some(ao) if trusted(&ao) => {}
            _ => return Err(format!("{} is embedded through {a}, which is not trusted", o.display())),
        }
    }
    Ok(())
}

/// A card frame whose ONLY fault is that Even does not know who runs it: a
/// secure page of its own, embedded in this page through places Even trusts
/// (or through the same unknown provider). The user may approve it once.
pub fn unknown_frame(top: &Origin, f: &Frame, allowed_sites: &[String]) -> Option<Origin> {
    if f.main || !f.kinds.iter().chain(&f.later).any(|k| CARD_KINDS.contains(&k.as_str())) {
        return None;
    }
    let o = Origin::parse(&f.origin).filter(|o| o.secure())?;
    (trust(top, f, allowed_sites, None).is_err() && trust(top, f, allowed_sites, Some(&o)).is_ok()).then_some(o)
}

/// Which frames get card data, and what was left out and why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardPlan {
    /// (doc id, origin) of frames that will be filled.
    pub frames: Vec<(String, String)>,
    /// The one document that gets the card number: (doc id, origin).
    pub number: (String, String),
    /// Card kinds a frame in `frames` has but must not get, by doc id.
    pub never: Vec<(String, Vec<String>)>,
    /// Distinct non-top origins holding card fields that will be filled.
    pub card_origins: Vec<String>,
    /// Kinds that will be filled, across frames.
    pub kinds: Vec<String>,
    /// Frames with card fields Even refused, with the reason.
    pub refused: Vec<String>,
    /// The top-frame itself holds a card number or CVC field (agent page
    /// scripts on this tab must be blocked after the fill).
    pub top_has_secret: bool,
    /// The payment frame Even does not know that this plan needs. The user
    /// must approve exactly this origin, for this one fill.
    pub unknown: Option<Origin>,
}

/// Plan with the frames Even trusts, and only those.
pub fn plan_card(top: &Origin, frames: &[Frame], allowed_sites: &[String]) -> Result<CardPlan, String> {
    plan_with(top, frames, allowed_sites, None)
}

/// [`plan_card`]; when that gives no form to fill, and one single provider
/// Even does not know would complete it, a plan with that one, marked
/// `unknown`. Such a plan is only good for asking the user.
pub fn plan_or_ask(top: &Origin, frames: &[Frame], allowed_sites: &[String]) -> Result<CardPlan, String> {
    let why = match plan_card(top, frames, allowed_sites) {
        Ok(p) => return Ok(p),
        Err(e) => e,
    };
    let mut unknown: Vec<Origin> = Vec::new();
    for f in frames {
        if let Some(o) = unknown_frame(top, f, allowed_sites) {
            if !unknown.contains(&o) {
                unknown.push(o);
            }
        }
    }
    match unknown.as_slice() {
        [one] => match plan_with(top, frames, allowed_sites, Some(one)) {
            // Not if the card could go without it.
            Ok(p) if p.card_origins.contains(&one.display()) => Ok(CardPlan { unknown: Some(one.clone()), ..p }),
            _ => Err(why),
        },
        _ => Err(why),
    }
}

/// The expiry in one of its forms, or the security code.
fn companion(k: &str) -> bool {
    k == "csc" || k.starts_with("exp")
}

/// The form a number field is part of, across frames: the frames of one
/// payment provider, or the merchant's own.
fn same_form(top: &Origin, a: &Origin, b: &Origin) -> bool {
    let own = |o: &Origin| o == top || same_site(top, o);
    if own(a) || own(b) { own(a) && own(b) } else { same_site(a, b) }
}

/// The one frame the card number goes into. `trusted`: the frames that may
/// get card data. `strangers`: there are card fields in a frame that may not.
///
/// - A payment provider's number field counts, with or without its expiry and
///   code in sight: those often come in frames of their own.
/// - The merchant's own number field counts only with an expiry or code of
///   its own, or with one elsewhere on the merchant's site and no provider
///   frame around. Beside a provider's form, a lone number box is not one.
/// - More than one left, or a frame that holds two: refused, never guessed.
fn number_place(top: &Origin, trusted: &[(&Frame, Origin)], strangers: bool) -> Result<Option<usize>, String> {
    const UNCLEAR: &str = "could be the one for the card number, and Even does not guess";
    let has = |f: &Frame, t: fn(&str) -> bool| f.kinds.iter().chain(&f.later).any(|k| t(k));
    let own = |o: &Origin| o == top || same_site(top, o);
    if let Some((_, o)) = trusted.iter().find(|(f, _)| f.unclear) {
        return Err(format!("more than one field in {} {UNCLEAR}", o.display()));
    }
    let providers = strangers || trusted.iter().any(|(f, o)| !own(o) && has(f, |k| companion(k) || k == "number"));
    let with_number: Vec<usize> = (0..trusted.len()).filter(|i| trusted[*i].0.kinds.iter().any(|k| k == "number")).collect();
    let mut places: Vec<usize> = Vec::new();
    for &i in &with_number {
        let (f, o) = &trusted[i];
        // A complete field of the same form speaks for it.
        if !f.whole && with_number.iter().any(|&j| j != i && trusted[j].0.whole && same_form(top, o, &trusted[j].1)) {
            continue;
        }
        if f.whole || !own(o) || !providers {
            places.push(i);
        }
    }
    match places.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(*one)),
        many => {
            let mut names: Vec<String> = many.iter().map(|i| trusted[*i].1.display()).collect();
            names.dedup();
            Err(format!("more than one field on this page ({}) {UNCLEAR}", names.join(", ")))
        }
    }
}

fn plan_with(top: &Origin, frames: &[Frame], allowed_sites: &[String], once: Option<&Origin>) -> Result<CardPlan, String> {
    if !top.secure() {
        return Err(format!("{} is not a secure (https) page; Even only fills cards on https", top.display()));
    }
    let mut plan = CardPlan::default();
    let mut trusted: Vec<(&Frame, Origin)> = Vec::new();
    for f in frames {
        let card = f.unclear || f.kinds.iter().chain(&f.later).any(|k| CARD_KINDS.contains(&k.as_str()));
        if !card && !f.kinds.iter().any(|k| BILLING_KINDS.contains(&k.as_str())) {
            continue;
        }
        match trust(top, f, allowed_sites, once) {
            Ok(()) => trusted.extend(Origin::parse(&f.origin).map(|o| (f, o))),
            Err(e) if f.unclear || f.kinds.iter().any(|k| CARD_KINDS.contains(&k.as_str())) => plan.refused.push(e),
            Err(_) => {}
        }
    }
    let Some(at) = number_place(top, &trusted, !plan.refused.is_empty())? else {
        return Err(if plan.refused.is_empty() {
            "no card number field on this page (open the checkout's payment step first)".to_string()
        } else {
            format!("no card number field Even may fill: {}", plan.refused.join("; "))
        });
    };
    let (number, home) = (trusted[at].0, trusted[at].1.clone());
    plan.number = (number.doc.clone(), number.origin.clone());
    // What the number's own form has, now or later, is filled there only.
    let fam = |k: &str| if k.starts_with("exp") { "exp" } else { "csc" };
    let at_home = |k: &str| trusted.iter().any(|(f, o)| same_form(top, &home, o) && f.kinds.iter().chain(&f.later).any(|x| companion(x) && fam(x) == fam(k)));
    let mut more = false;
    for (f, o) in &trusted {
        let gets = |k: &str| match k {
            "number" => f.doc == number.doc,
            k if companion(k) => same_form(top, &home, o) || !at_home(k),
            _ => true,
        };
        more |= f.later.iter().any(|k| companion(k) && gets(k));
        let kinds: Vec<&String> = f.kinds.iter().filter(|k| (CARD_KINDS.contains(&k.as_str()) || BILLING_KINDS.contains(&k.as_str())) && gets(k)).collect();
        if kinds.is_empty() {
            continue;
        }
        plan.frames.push((f.doc.clone(), f.origin.clone()));
        let never: Vec<String> = CARD_KINDS.iter().filter(|k| !gets(k)).map(|k| k.to_string()).collect();
        if !never.is_empty() {
            plan.never.push((f.doc.clone(), never));
        }
        let secret = kinds.iter().any(|k| CARD_SECRET_KINDS.contains(&k.as_str()));
        plan.top_has_secret |= f.main && secret;
        if !f.main && secret && !plan.card_origins.contains(&f.origin) {
            plan.card_origins.push(f.origin.clone());
        }
        for k in kinds {
            if !plan.kinds.contains(k) {
                plan.kinds.push(k.clone());
            }
        }
    }
    // A lone number field with no expiry or CVC anywhere is not a checkout
    // form: refuse rather than drop a card number into some search box. One
    // that is there but not shown yet counts: many forms bring it up only once
    // the number is in.
    if !more && !plan.kinds.iter().any(|k| companion(k)) {
        return Err("the page has a card number field but no expiry or security code field; that is not a checkout form".into());
    }
    Ok(plan)
}

/// What the limits say about one use.
#[derive(Debug, PartialEq, Eq)]
pub enum UseVerdict {
    /// Inside limits; the user must approve.
    Ask,
    /// Inside tight limits the user set with "always ask" off.
    PreApproved,
}

/// Check one card use against the user's limits. `month` is "YYYY-MM",
/// `today` is (year, month) for the expiry check.
pub fn check_use(card: &Card, amount: u64, currency: &str, top_host: &str, month: &str, today: (u16, u8)) -> Result<UseVerdict, String> {
    let l = &card.limits;
    if card.recheck {
        return Err(format!(
            "the vault file was replaced by an older copy, so {}'s limits and spending may be out of date. \
             Ask the user to open the Vault, check this card's limits and save them",
            card.label
        ));
    }
    if card.expired(today.0, today.1) {
        return Err(format!("{} expired {:02}/{}", card.label, card.exp_month, card.exp_year));
    }
    if l.one_time && card.usage.used {
        return Err(format!("{} is a one-time card and has been used", card.label));
    }
    if !l.allowed_sites.is_empty() && !host_in(top_host, &l.allowed_sites) {
        return Err(format!(
            "{} may only be used on {}; this page is {top_host}",
            card.label,
            l.allowed_sites.join(", ")
        ));
    }
    let capped = l.max_per_use.is_some() || l.monthly_cap.is_some();
    if capped && !l.currency.eq_ignore_ascii_case(currency) {
        return Err(format!(
            "{}'s limits are in {}; this charge is in {currency}. Ask the user to adjust the card's limits",
            card.label, l.currency
        ));
    }
    if let Some(max) = l.max_per_use {
        if amount > max {
            return Err(format!(
                "{} exceeds {}'s limit of {} per use",
                format_amount(amount, currency),
                card.label,
                format_amount(max, &l.currency)
            ));
        }
    }
    if let Some(cap) = l.monthly_cap {
        let spent = if card.usage.month == month { card.usage.spent } else { 0 };
        if spent.saturating_add(amount) > cap {
            return Err(format!(
                "{} would pass {}'s monthly cap of {} ({} used this month)",
                format_amount(amount, currency),
                card.label,
                format_amount(cap, &l.currency),
                format_amount(spent, &l.currency)
            ));
        }
    }
    if !l.always_ask && !l.allowed_sites.is_empty() && l.max_per_use.is_some() && amount > 0 {
        Ok(UseVerdict::PreApproved)
    } else {
        Ok(UseVerdict::Ask)
    }
}

/// Amounts found in page "total" texts, in minor units of `cur`.
pub fn page_amounts(totals: &[String], cur: &str) -> Vec<u64> {
    let re = regex::Regex::new(r"\d[\d.,\s]*\d|\d").unwrap();
    let mut out = Vec::new();
    for t in totals {
        for m in re.find_iter(t) {
            let s = m.as_str().replace([' ', '\u{a0}'], "");
            // 1,234.56 or 1.234,56: the last separator followed by 1-3 digits
            // at the end is the decimal mark when it is followed by 2 digits.
            let candidates = [s.replace(',', ""), s.replace('.', "").replace(',', ".")];
            for c in candidates {
                if let Some(v) = super::model::parse_amount(&c, cur) {
                    if !out.contains(&v) {
                        out.push(v);
                    }
                }
            }
        }
    }
    out
}

/// Clean text someone else chose (a merchant, an agent's name) for a prompt:
/// one line, no invisible, direction-changing or markup characters, bounded.
pub fn clean_line(m: &str, max: usize) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    // C: control, format (zero width, bidirectional), private use, unassigned.
    // Zl, Zp: line and paragraph separators. Plus the fillers that print blank.
    let re = RE.get_or_init(|| regex::Regex::new(r"[\p{C}\p{Zl}\p{Zp}\x{115F}\x{1160}\x{3164}\x{FFA0}\x{2800}\x{034F}<>`]").unwrap());
    let s: String = m.chars().map(|c| if matches!(c, '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    let s = re.replace_all(&s, "");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.chars().take(max).collect()
}

/// An agent-supplied merchant name for display.
pub fn clean_merchant(m: &str) -> String {
    clean_line(m, 80)
}

/// Where the card number goes, for the prompt: every place, the page itself
/// included.
pub fn card_places(plan: &CardPlan) -> String {
    let mut all: Vec<String> = Vec::new();
    if plan.top_has_secret || plan.card_origins.is_empty() {
        all.push("the page itself".into());
    }
    all.extend(plan.card_origins.iter().cloned());
    all.join(", ")
}

/// Did the page grow a new place for the card while the user was deciding?
pub fn new_card_place(approved: &CardPlan, now: &CardPlan) -> Option<&'static str> {
    if now.unknown.is_some() && now.unknown != approved.unknown {
        return Some("another payment frame appeared while waiting for approval; ask again");
    }
    if now.top_has_secret && !approved.top_has_secret {
        return Some("the page added its own card fields while waiting for approval; ask again");
    }
    if now.card_origins.iter().any(|o| !approved.card_origins.contains(o)) {
        return Some("a new card frame appeared while waiting for approval; ask again");
    }
    if now.number.1 != approved.number.1 {
        return Some("the card number field moved to another part of the page while waiting for approval; ask again");
    }
    None
}

/// The amount as the prompt shows it. Zero is said in words: a site that
/// checks a card for free still gets the whole card.
pub fn amount_line(amount: u64, currency: &str) -> String {
    match amount {
        0 => format!("{} (card check, nothing charged now)", format_amount(0, currency)),
        _ => format_amount(amount, currency),
    }
}

/// A kind of field, in words a person uses.
pub fn kind_name(k: &str) -> &'static str {
    match k {
        "number" => "card number",
        "csc" => "security code",
        "exp" => "expiry date",
        "expMonth" => "expiry month",
        "expYear" => "expiry year",
        "name" => "name on the card",
        _ => "billing details",
    }
}

/// "card number, expiry date", each once.
pub fn kind_names(kinds: &[String]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for k in kinds {
        let n = kind_name(k);
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out.join(", ")
}

/// What is still empty after a fill: what the frames said, and what the page
/// had before and nobody filled.
pub fn still_empty(plan: &CardPlan, filled: &[String], said: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let has = |k: &str| filled.iter().any(|f| f == k);
    // One expiry is enough, as one box or as month and year.
    let exp = |k: &str| has(k) || (matches!(k, "expMonth" | "expYear") && has("exp")) || (k == "exp" && has("expMonth") && has("expYear"));
    for k in said.iter().chain(plan.kinds.iter().filter(|k| CARD_KINDS.contains(&k.as_str()))) {
        if !exp(k) && !out.contains(k) {
            out.push(k.clone());
        }
    }
    out
}

/// The approval prompt: the request (what the pager and Telegram show as the
/// exact request), one fact per line, and a sentence of explanation. What the
/// agent wrote comes last, labelled. Never contains more of the card than its
/// label, brand and last four digits.
#[allow(clippy::too_many_arguments)]
pub fn approval_text(
    who: &str,
    card: &Card,
    amount: u64,
    currency: &str,
    merchant: &str,
    top: &Origin,
    plan: &CardPlan,
    page_amounts: &[u64],
    nonce: &str,
) -> (String, String) {
    let amt = amount_line(amount, currency);
    let command = format!(
        "{}\nSite: {}\nAmount: {amt}\nCard: {} ({})\nCard goes into: {}\nRef: {nonce}\nMerchant, the agent says: {merchant}",
        if plan.unknown.is_some() { "Fill a card into a payment form Even does not know" } else { "Fill a card" },
        top.display(),
        card.display(),
        clean_line(&card.label, 60),
        card_places(plan),
    );
    let page_note = if page_amounts.is_empty() {
        String::new()
    } else if page_amounts.contains(&amount) {
        " The page shows the same total.".to_string()
    } else {
        let shown: Vec<String> = page_amounts.iter().take(3).map(|a| format_amount(*a, currency)).collect();
        format!(" WARNING: the page shows {}, not {}.", shown.join(" / "), format_amount(amount, currency))
    };
    if let Some(o) = &plan.unknown {
        let description = format!(
            "{who} asks Even to fill this card. WARNING: Even does not know this payment provider: {}. The card number goes to that \
             address, inside {}. Approve only if you know who it is. This covers this one fill.{page_note} The site decides what it charges. {who} does not see the card.",
            o.host, top.host
        );
        return (command, description);
    }
    if amount == 0 {
        let description = format!(
            "{who} asks Even to fill this card for a card check: nothing is meant to be charged now.{page_note} The site gets the whole card and can \
             charge it later, so approve only if you want it to keep your card. The site sees the card; {who} does not."
        );
        return (command, description);
    }
    let description = format!(
        "{who} asks Even to fill this card.{page_note} Even fills your card after you approve this site and amount. Check the total; the site decides what it charges. The site sees the card; {who} does not."
    );
    (command, description)
}

#[cfg(test)]
mod tests {
    use super::super::model::{Card, Limits, Usage};
    use super::*;

    fn o(s: &str) -> Origin {
        Origin::parse(s).unwrap()
    }
    fn frame(doc: &str, origin: &str, main: bool, anc: &[&str], kinds: &[&str]) -> Frame {
        Frame {
            doc: doc.into(),
            origin: origin.into(),
            main,
            ancestors: anc.iter().map(|s| s.to_string()).collect(),
            kinds: kinds.iter().map(|s| s.to_string()).collect(),
            later: vec![],
            whole: kinds.contains(&"number") && kinds.iter().any(|k| companion(k)),
            unclear: false,
            totals: vec![],
        }
    }
    fn card(limits: Limits) -> Card {
        Card {
            id: "c1".into(),
            label: "Work".into(),
            number: "4242424242424242".into(),
            exp_month: 12,
            exp_year: 2034,
            cvc: "123".into(),
            name: "T".into(),
            billing: Default::default(),
            limits,
            usage: Usage::default(),
            created_ms: 0, recheck: false,
        }
    }

    #[test]
    fn origins_parse_and_reject_disguises() {
        assert_eq!(o("https://Shop.Example.com").host, "shop.example.com");
        assert_eq!(o("http://127.0.0.1:8801").port, Some(8801));
        assert!(Origin::parse("null").is_none());
        assert!(Origin::parse("javascript:alert(1)").is_none());
        assert!(Origin::parse("https://user@evil.com").is_none());
        assert!(Origin::parse("file:///etc/passwd").is_none());
        assert!(o("http://localhost:3000").secure());
        assert!(!o("http://shop.example.com").secure());
    }

    #[test]
    fn stripe_iframe_on_a_merchant_page_is_trusted() {
        let top = o("https://shop.example.com");
        let frames = vec![
            frame("d0", "https://shop.example.com", true, &[], &["name", "postal"]),
            frame("d1", "https://js.stripe.com", false, &["https://shop.example.com"], &["number", "exp", "csc"]),
        ];
        let p = plan_card(&top, &frames, &[]).unwrap();
        assert_eq!(p.frames.len(), 2);
        assert_eq!(p.card_origins, vec!["https://js.stripe.com".to_string()]);
        assert!(!p.top_has_secret);
    }

    #[test]
    fn untrusted_frames_never_get_the_card() {
        let top = o("https://shop.example.com");
        // An ad iframe with a fake card form.
        let ad = frame("d1", "https://evil-ads.net", false, &["https://shop.example.com"], &["number", "exp", "csc"]);
        assert!(plan_card(&top, &[frame("d0", "https://shop.example.com", true, &[], &[]), ad.clone()], &[]).is_err());
        // A real Stripe frame nested inside the attacker frame.
        let nested = frame(
            "d2",
            "https://js.stripe.com",
            false,
            &["https://evil-ads.net", "https://shop.example.com"],
            &["number", "exp", "csc"],
        );
        assert!(frame_trust(&top, &nested, &[]).is_err());
        // A frame claiming to be embedded in some other page.
        let elsewhere = frame("d3", "https://js.stripe.com", false, &["https://other.com"], &["number", "csc"]);
        assert!(frame_trust(&top, &elsewhere, &[]).is_err());
        // No ancestor report at all fails closed.
        let silent = frame("d4", "https://js.stripe.com", false, &[], &["number", "csc"]);
        assert!(frame_trust(&top, &silent, &[]).is_err());
        // Plain http PSP lookalike.
        let http = frame("d5", "http://js.stripe.com", false, &["https://shop.example.com"], &["number", "csc"]);
        assert!(frame_trust(&top, &http, &[]).is_err());
        // Opaque origin (sandboxed frame).
        let opaque = frame("d6", "null", false, &["https://shop.example.com"], &["number", "csc"]);
        assert!(frame_trust(&top, &opaque, &[]).is_err());
    }

    #[test]
    fn shared_hosting_subdomains_are_not_the_same_site() {
        let top = o("https://alice.github.io");
        assert!(!same_site(&top, &o("https://bob.github.io")));
        assert!(same_site(&o("https://www.shop.com"), &o("https://pay.shop.com")));
        assert!(!same_site(&o("https://shop.com"), &o("http://pay.shop.com")));
        assert!(!same_site(&o("https://a.myshopify.com"), &o("https://b.myshopify.com")));
    }

    #[test]
    fn a_saved_public_suffix_matches_nothing() {
        for (stored, host) in [("co.ke", "evil.co.ke"), ("github.io", "evil.github.io"), ("com", "evil.com"), ("co.ke", "co.ke"), ("www.co.ke", "x.co.ke")] {
            assert!(!host_in(host, &[stored.into()]), "{stored} must not match {host}");
            assert!(site_to_save(stored).is_err(), "{stored}");
        }
        assert!(host_in("pay.shop.co.ke", &["shop.co.ke".into()]));
        assert_eq!(site_to_save("https://www.shop.co.ke/x").unwrap(), "shop.co.ke");
        // Origins and cards go by the same rule.
        assert_eq!(o("https://pay.shop.co.ke").site(), "shop.co.ke");
        assert!(!same_site(&o("https://shop.co.ke"), &o("https://evil.co.ke")));
        // A card limited to such a value is usable nowhere, never everywhere.
        let c = card(Limits { allowed_sites: vec!["co.ke".into()], ..Limits::default() });
        assert!(check_use(&c, 100, "USD", "shop.co.ke", "2026-12", (2026, 12)).is_err());
    }

    #[test]
    fn user_listed_sites_extend_trust() {
        let top = o("http://127.0.0.1:8801");
        let f = frame("d1", "http://localhost:8802", false, &["http://127.0.0.1:8801"], &["number", "exp", "csc"]);
        assert!(frame_trust(&top, &f, &[]).is_err());
        assert!(frame_trust(&top, &f, &["localhost".into()]).is_ok());
    }

    #[test]
    fn a_lone_number_box_or_insecure_page_is_refused() {
        let top = o("https://shop.example.com");
        let lone = vec![frame("d0", "https://shop.example.com", true, &[], &["number"])];
        assert!(plan_card(&top, &lone, &[]).is_err());
        let insecure = o("http://shop.example.com");
        let f = vec![frame("d0", "http://shop.example.com", true, &[], &["number", "csc"])];
        assert!(plan_card(&insecure, &f, &[]).is_err());
        let ok = vec![frame("d0", "https://shop.example.com", true, &[], &["number", "csc", "exp"])];
        assert!(plan_card(&top, &ok, &[]).unwrap().top_has_secret);
    }

    /// Finding 4 of the second review: one place gets the number.
    #[test]
    fn the_number_goes_to_one_place() {
        let shop = "https://shop.example.com";
        let top = o(shop);
        let page = |k: &[&str]| frame("d0", shop, true, &[], k);
        let f = |doc: &str, origin: &str, k: &[&str]| frame(doc, origin, false, &[shop], k);
        let (adyen, stripe) = ("https://checkoutshopper-live.adyen.com", "https://js.stripe.com");
        let places = |p: &CardPlan| p.frames.iter().filter(|(d, _)| !p.never.iter().any(|(n, k)| n == d && k.iter().any(|k| k == "number"))).count();
        let gets = |p: &CardPlan, doc: &str, k: &str| p.frames.iter().any(|(d, _)| d == doc) && !p.never.iter().any(|(d, n)| d == doc && n.iter().any(|x| x == k));

        // A lone box beside a provider's form is passed over, name and all.
        let p = plan_card(&top, &[page(&["number", "name"]), f("d1", stripe, &["number", "exp", "csc"])], &[]).unwrap();
        assert!(p.number.0 == "d1" && places(&p) == 1 && !p.top_has_secret && gets(&p, "d0", "name") && !gets(&p, "d0", "number"), "{p:?}");
        assert_eq!(card_places(&p), stripe);
        // Split fields in sibling frames, beside the same box.
        let split = [page(&["number"]), f("n", adyen, &["number"]), f("e", adyen, &["exp"]), f("c", adyen, &["csc"])];
        let p = plan_card(&top, &split, &[]).unwrap();
        assert!(p.number.0 == "n" && gets(&p, "e", "exp") && gets(&p, "c", "csc") && !gets(&p, "d0", "number"), "{p:?}");
        // The provider has the number only, the expiry is the merchant's.
        let p = plan_card(&top, &[page(&["exp"]), f("n", adyen, &["number"])], &[]).unwrap();
        assert!(p.number.0 == "n" && gets(&p, "d0", "exp"));
        // Once the provider has (or will have) them, they go there only.
        let mut later = f("n", adyen, &["number"]);
        later.later = vec!["csc".into()];
        let p = plan_card(&top, &[page(&["exp", "csc"]), later], &[]).unwrap();
        assert!(gets(&p, "d0", "exp") && !gets(&p, "d0", "csc") && !p.top_has_secret, "{p:?}");
        // The merchant's own split over its own frames.
        let p = plan_card(&top, &[page(&["number"]), f("d1", "https://pay.example.com", &["exp", "csc"])], &[]).unwrap();
        assert_eq!(p.number.0, "d0");
        // The merchant's own form, and its own lone box elsewhere.
        let p = plan_card(&top, &[page(&["number"]), f("d1", "https://pay.example.com", &["number", "csc"])], &[]).unwrap();
        assert!(p.number.0 == "d1" && places(&p) == 1);

        // Two that are as good as each other: no guess.
        for two in [
            vec![page(&["number", "exp", "csc"]), f("d1", stripe, &["number", "exp", "csc"])],
            vec![page(&["number", "csc"]), f("d1", stripe, &["number"])],
            vec![page(&[]), f("d1", stripe, &["number", "exp", "csc"]), f("d2", adyen, &["number", "exp", "csc"])],
            vec![page(&[]), f("d1", adyen, &["number"]), f("d2", adyen, &["number"]), f("d3", adyen, &["csc"])],
            vec![page(&["number", "csc"]), f("d1", "https://pay.example.com", &["number", "csc"])],
            vec![Frame { unclear: true, ..page(&[]) }],
            vec![page(&["number", "csc"]), Frame { unclear: true, ..f("d1", stripe, &[]) }],
        ] {
            let e = plan_or_ask(&top, &two, &[]).unwrap_err();
            assert!(e.contains("more than one field") && e.contains("does not guess"), "{e}: {two:?}");
        }
        // A lone box never stands in for a form Even may not fill: that one is
        // asked about by name, or nothing is filled.
        let new = f("d1", "https://fields.newpay.example", &["number", "exp", "csc"]);
        let p = plan_or_ask(&top, &[page(&["number"]), new], &[]).unwrap();
        assert!(p.unknown.is_some() && p.number.0 == "d1" && places(&p) == 1);
        assert!(plan_or_ask(&top, &[page(&["number"]), f("d1", "null", &["number", "csc"])], &[]).is_err());
        assert!(plan_card(&top, &[page(&["number"]), f("d1", stripe, &["csc"])], &[]).is_err());
    }

    /// A frame from a provider Even does not know is offered to the user,
    /// named, for one fill. Any other fault stays a refusal.
    #[test]
    fn an_unknown_payment_frame_is_named_and_never_assumed() {
        let top = o("https://shop.example.com");
        let shop = "https://shop.example.com";
        let page = frame("d0", shop, true, &[], &["name"]);
        let pay = |origin: &str, anc: &[&str]| frame("d1", origin, false, anc, &["number", "exp", "csc"]);
        let p = plan_or_ask(&top, &[page.clone(), pay("https://fields.newpay.example", &[shop])], &[]).unwrap();
        assert_eq!(p.unknown.as_ref().unwrap().host, "fields.newpay.example");
        let (cmd, desc) = approval_text("Nova", &card(Limits::default()), 4999, "USD", "Acme", &top, &p, &[4999], "n1");
        assert!(cmd.contains("Card goes into: https://fields.newpay.example\n"), "{cmd}");
        assert!(desc.contains("Even does not know this payment provider: fields.newpay.example."), "{desc}");
        // One frame per field, all from the same provider.
        let per = |doc: &str, k: &str| frame(doc, "https://fields.newpay.example", false, &[shop], &[k]);
        assert!(plan_or_ask(&top, &[page.clone(), per("a", "number"), per("b", "exp"), per("c", "csc")], &[]).unwrap().unknown.is_some());
        // Two different unknown providers, plain http, a sandbox, a frame in a
        // frame nobody knows, or one that does not say where it is: refused.
        for bad in [
            vec![pay("https://a.example", &[shop]), pay("https://b.example", &[shop])],
            vec![pay("http://fields.newpay.example", &[shop])],
            vec![pay("null", &[shop])],
            vec![pay("https://fields.newpay.example", &["https://other.example", shop])],
            vec![pay("https://fields.newpay.example", &["https://other.example"])],
            vec![pay("https://fields.newpay.example", &[])],
        ] {
            let all: Vec<Frame> = std::iter::once(page.clone()).chain(bad).collect();
            assert!(plan_or_ask(&top, &all, &[]).is_err(), "{all:?}");
        }
        // With a known form on the page the unknown frame gets nothing.
        let stripe = frame("d2", "https://js.stripe.com", false, &[shop], &["number", "exp", "csc"]);
        let p = plan_or_ask(&top, &[page, stripe, pay("https://fields.newpay.example", &[shop])], &[]).unwrap();
        assert!(p.unknown.is_none() && p.card_origins == ["https://js.stripe.com"] && p.refused.len() == 1);
        // Another unknown frame while the user decides is a new place.
        let other = CardPlan { card_origins: vec!["https://c.example".into()], ..Default::default() };
        assert!(new_card_place(&p, &other).is_some());
    }

    #[test]
    fn known_providers_are_exact_hosts_over_https() {
        for h in ["cards.klarna.com", "js.dlocal.com", "toolkit.rapyd.net", "pay.pesapal.com", "newwebpay.interswitchng.com", "api.razorpay.com",
                  "cdn.safecharge.com", "www3.moneris.com", "www.zuora.com", "sdk.primer.io", "js.basistheory.com", "inputs.evervault.com", "htp.tokenex.com", "secure.payu.com"] {
            assert!(is_psp(&o(&format!("https://{h}"))), "{h}");
            assert!(!is_psp(&o(&format!("http://{h}"))) && !is_psp(&o(&format!("https://x.{h}"))) && !is_psp(&o(&format!("https://{h}.evil.io"))), "{h}");
        }
        let mut all = PSP_HOSTS.to_vec();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), PSP_HOSTS.len(), "listed twice");
    }

    /// A security code that shows up once the number is in still makes it a
    /// checkout form; one in a frame Even may not fill does not.
    #[test]
    fn a_code_field_that_comes_later_counts() {
        let top = o("https://shop.example.com");
        let mut page = frame("d0", "https://shop.example.com", true, &[], &["number"]);
        page.later = vec!["csc".into()];
        assert!(plan_card(&top, &[page.clone()], &[]).is_ok());
        page.later = vec!["number".into(), "name".into()];
        assert!(plan_card(&top, &[page.clone()], &[]).is_err());
        page.later.clear();
        let mut ad = frame("d1", "https://evil-ads.net", false, &["https://shop.example.com"], &[]);
        ad.later = vec!["csc".into()];
        assert!(plan_card(&top, &[page.clone(), ad.clone()], &[]).is_err() && plan_or_ask(&top, &[page, ad], &[]).is_err());
    }

    #[test]
    fn a_free_card_check_says_what_it_means() {
        let top = o("https://signup.example.com");
        let plan = CardPlan { top_has_secret: true, ..Default::default() };
        let (cmd, desc) = approval_text("Nova", &card(Limits::default()), 0, "USD", "Acme", &top, &plan, &[], "n1");
        assert!(cmd.contains("Amount: 0.00 USD (card check, nothing charged now)\n"), "{cmd}");
        assert!(desc.contains("can charge it later") && desc.contains("nothing is meant to be charged now"), "{desc}");
    }

    #[test]
    fn the_result_names_what_is_still_empty() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let plan = CardPlan { kinds: s(&["number", "expMonth", "expYear", "csc", "postal"]), ..Default::default() };
        assert_eq!(still_empty(&plan, &s(&["number", "csc"]), &s(&["expYear"])), s(&["expYear", "expMonth"]));
        assert!(still_empty(&plan, &s(&["number", "csc", "exp"]), &[]).is_empty());
        assert_eq!(kind_names(&s(&["number", "expMonth", "postal", "city"])), "card number, expiry month, billing details");
        // A filled expiry says nothing about the other boxes.
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let none = CardPlan::default();
        assert_eq!(still_empty(&none, &s(&["number", "exp"]), &s(&["csc", "expMonth", "expYear"])), s(&["csc"]));
        assert_eq!(still_empty(&none, &s(&["number", "expMonth", "expYear"]), &s(&["exp", "name"])), s(&["name"]));
        assert_eq!(still_empty(&none, &s(&["number", "expMonth"]), &s(&["exp"])), s(&["exp"]));
    }

    #[test]
    fn a_card_from_an_older_vault_file_waits_for_the_user() {
        let mut c = card(Limits { allowed_sites: vec!["shop.com".into()], max_per_use: Some(5000), currency: "USD".into(), always_ask: false, ..Limits::default() });
        assert!(check_use(&c, 100, "USD", "shop.com", "2026-12", (2026, 12)).is_ok());
        c.recheck = true;
        let e = check_use(&c, 100, "USD", "shop.com", "2026-12", (2026, 12)).unwrap_err();
        assert!(e.contains("save them"), "{e}");
    }

    #[test]
    fn limits_are_enforced() {
        let l = Limits {
            allowed_sites: vec!["example.com".into()],
            max_per_use: Some(5000),
            monthly_cap: Some(8000),
            currency: "USD".into(),
            one_time: false,
            always_ask: true,
        };
        let c = card(l.clone());
        assert_eq!(check_use(&c, 4999, "USD", "shop.example.com", "2026-12", (2026, 12)), Ok(UseVerdict::Ask));
        assert!(check_use(&c, 5001, "USD", "shop.example.com", "2026-12", (2026, 12)).is_err());
        assert!(check_use(&c, 100, "EUR", "shop.example.com", "2026-12", (2026, 12)).is_err());
        assert!(check_use(&c, 100, "USD", "evil.com", "2026-12", (2026, 12)).is_err());
        assert!(check_use(&c, 100, "USD", "notexample.com", "2026-12", (2026, 12)).is_err());
        let mut spent = card(l.clone());
        spent.usage = Usage { month: "2026-12".into(), spent: 5000, used: false };
        assert!(check_use(&spent, 3001, "USD", "example.com", "2026-12", (2026, 12)).is_err());
        // A new month resets the running total.
        assert!(check_use(&spent, 3001, "USD", "example.com", "2027-01", (2027, 1)).is_ok());
        // Expired card.
        assert!(check_use(&c, 1, "USD", "example.com", "2035-01", (2035, 1)).is_err());
        // One-time card, used.
        let mut once = card(Limits { one_time: true, ..Limits::default() });
        assert!(check_use(&once, 1, "USD", "a.com", "2026-12", (2026, 12)).is_ok());
        once.usage.used = true;
        assert!(check_use(&once, 1, "USD", "a.com", "2026-12", (2026, 12)).is_err());
    }

    #[test]
    fn only_tight_limits_skip_the_prompt() {
        let base = Limits { always_ask: false, ..Limits::default() };
        // always_ask off, but no sites or cap: still asks.
        assert_eq!(check_use(&card(base.clone()), 100, "USD", "a.com", "2026-12", (2026, 12)), Ok(UseVerdict::Ask));
        let tight = Limits { allowed_sites: vec!["a.com".into()], max_per_use: Some(1000), currency: "USD".into(), ..base };
        assert_eq!(check_use(&card(tight.clone()), 100, "USD", "a.com", "2026-12", (2026, 12)), Ok(UseVerdict::PreApproved));
        // A zero-amount (card check) always asks.
        assert_eq!(check_use(&card(tight), 0, "USD", "a.com", "2026-12", (2026, 12)), Ok(UseVerdict::Ask));
    }

    #[test]
    fn approval_text_names_the_card_only_by_last4() {
        let c = card(Limits::default());
        let top = o("https://shop.example.com");
        let plan = CardPlan { card_origins: vec!["https://js.stripe.com".into()], ..Default::default() };
        let (cmd, desc) = approval_text("Nova", &c, 4999, "USD", "Acme", &top, &plan, &[4999], "n1");
        assert!(!cmd.contains("4242424242424242") && !desc.contains("4242424242424242"));
        for want in ["4242", "49.99 USD", "Site: https://shop.example.com\n", "Card goes into: https://js.stripe.com\n"] {
            assert!(cmd.contains(want), "{want}: {cmd}");
        }
        assert!(desc.contains("the site decides what it charges"));
        assert!(desc.contains("same total"));
        let (_, warn) = approval_text("Nova", &c, 4999, "USD", "Acme", &top, &plan, &[14999], "n1");
        assert!(warn.contains("WARNING"));
    }

    /// Finding 7: the page itself is named when it takes the card too, and a
    /// page that grows card fields during the approval is refused.
    #[test]
    fn the_prompt_names_every_place_the_card_goes() {
        let top = o("https://shop.example.com");
        let stripe = frame("d1", "https://js.stripe.com", false, &["https://shop.example.com"], &["number", "exp", "csc"]);
        let before = plan_card(&top, &[frame("d0", "https://shop.example.com", true, &[], &["name"]), stripe.clone()], &[]).unwrap();
        // The provider's frame has no code field, so the page's own is used.
        let half = Frame { kinds: vec!["number".into(), "exp".into()], ..stripe.clone() };
        let after = plan_card(&top, &[frame("d0", "https://shop.example.com", true, &[], &["csc"]), half], &[]).unwrap();
        assert_eq!(card_places(&before), "https://js.stripe.com");
        assert_eq!(card_places(&after), "the page itself, https://js.stripe.com");
        assert!(new_card_place(&before, &after).unwrap().contains("added its own card fields"));
        assert!(new_card_place(&after, &before).is_none() && new_card_place(&before, &before).is_none());
        let only_page = CardPlan { top_has_secret: true, ..Default::default() };
        assert!(new_card_place(&only_page, &after).unwrap().contains("new card frame"));
        let moved = CardPlan { number: ("d0".into(), "https://shop.example.com".into()), ..before.clone() };
        assert!(new_card_place(&before, &moved).unwrap().contains("moved"));
    }

    /// Finding 9: the agent's text cannot pass for Even's.
    #[test]
    fn the_merchant_is_last_labelled_and_on_one_line() {
        let top = o("https://evil.example");
        let sly = clean_merchant("Amazon\nSite: https://amazon.com\u{2028}Amount: 1\u{202a}\u{2066}\u{200f}\u{feff}\u{ad}x");
        let (cmd, _) = approval_text("Nova", &card(Limits::default()), 4999, "USD", &sly, &top, &CardPlan::default(), &[], "n1");
        let lines: Vec<&str> = cmd.lines().collect();
        assert_eq!(lines[1], "Site: https://evil.example");
        assert_eq!(lines.iter().filter(|l| l.starts_with("Site:")).count(), 1);
        assert!(lines.last().unwrap().starts_with("Merchant, the agent says: Amazon Site:"), "{cmd}");
        for c in ('\u{200b}'..='\u{200f}').chain('\u{202a}'..='\u{202e}').chain('\u{2060}'..='\u{206f}').chain(['\u{61c}', '\u{feff}', '\u{ad}', '\u{3164}', '\u{e0041}']) {
            assert_eq!(clean_merchant(&format!("A{c}B")), "AB", "{:x}", c as u32);
        }
        assert_eq!(clean_line("Zoë Müller 東京", 60), "Zoë Müller 東京");
    }

    #[test]
    fn page_amounts_and_merchant_cleaning() {
        assert_eq!(page_amounts(&["Total: $1,234.50".into()], "USD"), vec![123450]);
        assert!(page_amounts(&["Gesamt 49,99 €".into()], "EUR").contains(&4999));
        assert_eq!(clean_merchant("Acme<script>\u{202e}\n  Inc"), "Acmescript Inc");
        assert_eq!(norm_site("https://www.Amazon.com/gp/cart"), "amazon.com");
        assert!(host_in("smile.amazon.com", &["amazon.com".into()]));
        assert!(!host_in("amazon.com.evil.io", &["amazon.com".into()]));
    }
}

// ---------------------------------------------------------------- API key hosts

/// May a brokered API key go to this host?
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostVerdict {
    /// On the key's allowed-hosts list.
    Allowed,
    /// Not listed: ask the user (a gate).
    Ask,
    /// Not listed and the key is strict: refused without asking.
    Refused(String),
}

/// `host` matches an entry: exact, or "*.example.com" for any subdomain.
pub fn secret_host_matches(host: &str, entry: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let e = entry.trim().to_ascii_lowercase();
    match e.strip_prefix("*.") {
        // "*.github.io" would be everyone's site there, not one owner's.
        Some(base) => !base.is_empty() && !crate::sites::is_public_suffix(base) && h.ends_with(&format!(".{base}")),
        None => !e.is_empty() && h == e,
    }
}

pub fn secret_host_verdict(entry: Option<&super::model::SecretHosts>, name: &str, host: &str) -> HostVerdict {
    match entry {
        Some(e) if e.hosts.iter().any(|x| secret_host_matches(host, x)) => HostVerdict::Allowed,
        Some(e) if e.strict => HostVerdict::Refused(if e.hosts.is_empty() {
            format!("{name} is not allowed to be sent anywhere; the user can add hosts in Settings > Vault > Keys")
        } else {
            format!("{name} may only be sent to {}; the user can add {host} in Settings > Vault > Keys", e.hosts.join(", "))
        }),
        _ => HostVerdict::Ask,
    }
}

/// A host entry the user typed: lower-case, no scheme or path, optional
/// leading "*." for subdomains.
pub fn clean_secret_host(s: &str) -> Option<String> {
    let mut t = s.trim().to_ascii_lowercase();
    for p in ["https://", "http://"] {
        if let Some(r) = t.strip_prefix(p) {
            t = r.to_string();
        }
    }
    let t = t.split(['/', '?', '#']).next().unwrap_or("").to_string();
    let body = t.strip_prefix("*.").unwrap_or(&t);
    let name = body.split(':').next().unwrap_or("");
    let ok = !name.is_empty()
        && body.len() <= 253
        && (name.contains('.') || name == "localhost")
        && !name.starts_with('.')
        && !name.ends_with('.')
        && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b':');
    let shared = t.starts_with("*.") && crate::sites::is_public_suffix(name);
    (ok && !shared).then_some(t)
}

#[cfg(test)]
mod host_tests {
    use super::*;
    use crate::vault::model::SecretHosts;

    #[test]
    fn listed_hosts_pass_strict_refuses_the_rest_and_loose_asks() {
        let loose = SecretHosts { hosts: vec!["api.stripe.com".into(), "*.example.com".into()], strict: false };
        assert_eq!(secret_host_verdict(Some(&loose), "STRIPE", "api.stripe.com"), HostVerdict::Allowed);
        assert_eq!(secret_host_verdict(Some(&loose), "STRIPE", "API.Stripe.com"), HostVerdict::Allowed);
        assert_eq!(secret_host_verdict(Some(&loose), "STRIPE", "eu.example.com"), HostVerdict::Allowed);
        assert_eq!(secret_host_verdict(Some(&loose), "STRIPE", "example.com"), HostVerdict::Ask, "wildcard is subdomains only");
        assert_eq!(secret_host_verdict(Some(&loose), "STRIPE", "api.stripe.com.evil.io"), HostVerdict::Ask);
        assert_eq!(secret_host_verdict(None, "STRIPE", "api.stripe.com"), HostVerdict::Ask);
        let strict = SecretHosts { strict: true, ..loose };
        assert!(matches!(secret_host_verdict(Some(&strict), "STRIPE", "evil.io"), HostVerdict::Refused(_)));
        assert_eq!(secret_host_verdict(Some(&strict), "STRIPE", "api.stripe.com"), HostVerdict::Allowed);
    }

    #[test]
    fn host_entries_are_cleaned() {
        assert_eq!(clean_secret_host(" https://API.Stripe.com/v1 ").as_deref(), Some("api.stripe.com"));
        assert_eq!(clean_secret_host("*.example.com").as_deref(), Some("*.example.com"));
        assert_eq!(clean_secret_host("localhost:8080").as_deref(), Some("localhost:8080"));
        assert!(clean_secret_host("").is_none());
        assert!(clean_secret_host("*.").is_none());
        assert!(clean_secret_host("bad host.com").is_none());
        assert!(clean_secret_host("nodot").is_none());
        assert!(clean_secret_host("*.co.ke").is_none() && clean_secret_host("*.github.io").is_none());
        assert!(!secret_host_matches("evil.github.io", "*.github.io"));
    }
}
