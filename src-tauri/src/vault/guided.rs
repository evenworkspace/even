//! Guided filling: for a card form Even does not recognise.
//!
//! The user clicks a box on the page; Even shows, in its own window, which
//! site that box belongs to, and fills that one box when the user says so.
//! Then the next: card number, expiry, security code, name.
//!
//! An agent can ask for this but not take part in it. Its request is answered
//! only at this computer (DESK_GATE), and from the approval to the end the
//! tab takes nothing from any agent: no clicks, typing, scripts or pictures
//! ([`busy`], checked in input.rs and bridge.rs). The buttons are Even's own
//! commands, which no page and no agent can call (own_ui.rs), in a part of
//! Even's window agents cannot press (data-even-private). Only a real click
//! from the browser counts on the page.
//!
//! Limits, the lock and the spend record are the ones every card fill has.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::OnceLock;

use super::*;

/// How long the user has for the whole form.
const SESSION_FOR: Duration = Duration::from_secs(5 * 60);
const POLL: Duration = Duration::from_millis(300);

pub const STEPS: &[&str] = &["number", "exp", "csc", "name"];

/// The box the user clicked, as Even's window shows it.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxView {
    /// Names this click; "Fill" sends it back.
    pub id: String,
    /// Whose box it is: "https://js.stripe.com".
    pub site: String,
    /// This page's own site, a known payment provider, or a site on the card's
    /// list. False: Even shows a warning.
    pub known: bool,
    /// It looks like a box for something else ("this looks like the security
    /// code"), in words.
    pub looks_like: Option<String>,
    /// Why Even will not fill it at all.
    pub refused: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidedView {
    /// The browser tab.
    pub label: String,
    pub card: String,
    pub site: String,
    pub amount: String,
    /// What the next box is for: number, exp, expYear, csc, name.
    pub step: String,
    pub step_name: String,
    pub done: Vec<String>,
    pub picked: Option<BoxView>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Fill(String),
    Skip,
    Done,
}

struct Live {
    view: GuidedView,
    tx: Sender<Act>,
}

fn live() -> &'static Mutex<Option<Live>> {
    static L: OnceLock<Mutex<Option<Live>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(None))
}

/// A guided fill is running in this tab: the user alone uses it.
pub fn busy(label: &str) -> bool {
    live().lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|l| l.view.label == label)
}

pub const BUSY_MSG: &str = "The user is filling a card in this tab themselves. Nothing else can use the tab until they finish";

/// Takes the session away however the fill ends.
struct Running<'a> {
    app: &'a AppHandle,
}

impl Running<'_> {
    fn start(app: &AppHandle, view: GuidedView) -> (Running<'_>, Receiver<Act>) {
        let (tx, rx) = std::sync::mpsc::channel();
        *live().lock().unwrap_or_else(|e| e.into_inner()) = Some(Live { view, tx });
        let r = Running { app };
        r.show();
        (r, rx)
    }
    fn show(&self) {
        let _ = self.app.emit("vault-guided", state());
    }
    fn set(&self, f: impl FnOnce(&mut GuidedView)) {
        if let Some(l) = live().lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            f(&mut l.view);
        }
        self.show();
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *live().lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.show();
    }
}

#[cfg(feature = "vault-e2e")]
pub(super) fn now() -> Option<GuidedView> {
    state()
}

fn state() -> Option<GuidedView> {
    live().lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|l| l.view.clone())
}

pub(super) fn act(a: Act) -> bool {
    live().lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|l| l.tx.send(a).is_ok())
}

/// What the clicked box is, and whether Even may fill it. `kinds`: what the
/// box looks like; the frame is judged by its origin and where it sits.
pub(super) fn judge(top: &Origin, f: &policy::Frame, kind: Option<&str>, step: &str, allowed: &[String], id: String) -> BoxView {
    let origin = Origin::parse(&f.origin);
    let site = origin.as_ref().map(|o| o.display()).unwrap_or_else(|| "a page with no address".into());
    let embedded_here = f.main || f.ancestors.last().and_then(|a| Origin::parse(a)).as_ref() == Some(top);
    let refused = match &origin {
        None => Some("This box is in a page that does not say whose it is. Even does not fill it.".to_string()),
        Some(o) if !o.secure() => Some("This box is not on a secure (https) page. Even does not fill it.".to_string()),
        Some(_) if !embedded_here => Some("Even cannot tell that this box is part of this page.".to_string()),
        _ => None,
    };
    let same = |k: &str| k == step || (step.starts_with("exp") && k.starts_with("exp"));
    BoxView {
        id,
        site,
        known: refused.is_none() && policy::frame_trust(top, f, allowed).is_ok(),
        looks_like: kind.filter(|k| !same(k)).map(|k| policy::kind_name(k).to_string()),
        refused,
    }
}

fn step_name(step: &str) -> String {
    policy::kind_name(step).to_string()
}

/// The step after this one. A lone month box is followed by the year.
pub(super) fn next_step(step: &str, filled: Option<&str>) -> Option<&'static str> {
    if filled == Some("expMonth") {
        return Some("expYear");
    }
    let base = if step == "expYear" { "exp" } else { step };
    STEPS.iter().position(|s| *s == base).and_then(|i| STEPS.get(i + 1)).copied()
}

/// Only what this step needs goes to the page.
pub(super) fn values_for(card: &Card, step: &str) -> Value {
    let all = card_values(card);
    let mut out = json!({});
    for k in match step { "number" => &["number"][..], "csc" => &["csc"], "name" => &["name"], _ => &["expMonth", "expYear"] } {
        out[*k] = all[*k].clone();
    }
    out
}

/// The whole guided fill. `who`: the agent that asked, or `None` when the user
/// started it in the Vault screen, where their own click is the approval.
pub fn run(app: &AppHandle, who: Option<&Asker>, label: &str, req: CardFillReq) -> Result<Value, String> {
    let _turn = fill_lock().try_lock().map_err(|_| "another vault fill is in progress (waiting for approval?); try again after it finishes")?;
    let ask = CardAsk::read(&req)?;
    let card = &ask.card;
    let actor = who.map(|w| w.actor.as_str()).unwrap_or("user");
    let (item, amount_txt) = (card_item(card), ask.amount_txt());
    let refuse = |why: &str, site: Option<&str>| -> Result<Value, String> {
        note_vault(actor, "refuse", &item, site, Some(&amount_txt), Some(why), LedgerDecision::Denied, now_ms());
        Ok(result(false, vec![], why))
    };
    let frames = fill::scan(app, label, "card")?;
    let main = frames.iter().find(|f| f.main).ok_or("Even could not read this page")?;
    let top = Origin::parse(&main.origin).ok_or("this page has no web origin")?;
    let site = top.display();
    if !top.secure() {
        return refuse(&format!("{site} is not a secure (https) page; Even only fills cards on https"), Some(&site));
    }
    let (y, m, month) = today();
    if let Err(e) = policy::check_use(card, ask.amount, &ask.cur, &top.host, &month, (y, m)) {
        return refuse(&e, Some(&site));
    }
    if let Err(e) = scripted::check(app, label, &top, std::slice::from_ref(&top)) {
        return refuse(&e, Some(&site));
    }
    if let Some(w) = who {
        let command = format!(
            "Fill a card with your help\nSite: {site}\nAmount: {}\nCard: {} ({})\nCard goes into: the boxes you click\nRef: {}\nMerchant, the agent says: {}",
            policy::amount_line(ask.amount, &ask.cur), card.display(), policy::clean_line(&card.label, 60), rand_hex(4), ask.merchant,
        );
        let description = format!(
            "{} could not find the card form on this page and asks for your help. If you approve, click each card box on the page yourself; Even shows whose box it is \
             before it fills it. The site decides what it charges. {} does not see the card.{}",
            w.name, w.name, scripted_note(&top)
        );
        let gate = crate::gates::register(app, &w.run_id, &w.name, "even_card_fill", &command, &description, "", DESK_GATE);
        let (ok, action, reason) = wait_gate(app, &gate, approval_window());
        note_vault(actor, action, &item, Some(&site), Some(&amount_txt), Some(&format!("guided; {}; {reason}", ask.merchant)), if ok { LedgerDecision::Allowed } else { LedgerDecision::Denied }, now_ms());
        if !ok {
            return Ok(result(false, vec![], if action == "expire" { "the user did not approve in time (denied by default)" } else { "the user denied this payment" }));
        }
    } else {
        note_vault(actor, "approve", &item, Some(&site), Some(&amount_txt), Some(&format!("guided; {}", ask.merchant)), LedgerDecision::Allowed, now_ms());
    }

    // The tab is the user's from here: announce it, then lock.
    let (session, acts) = Running::start(
        app,
        GuidedView {
            label: label.into(),
            card: item.clone(),
            site: site.clone(),
            amount: policy::amount_line(ask.amount, &ask.cur),
            step: "number".into(),
            step_name: step_name("number"),
            done: vec![],
            picked: None,
            note: String::new(),
        },
    );
    let doc = main.doc.clone();
    if fill::main_doc(app, label) != Some((doc.clone(), main.origin.clone())) {
        return refuse("the page changed while waiting for approval; ask again", Some(&site));
    }
    let lock = match TabLock::take(app, label, &doc, &top, std::slice::from_ref(&top)) {
        Ok(l) => l,
        Err(e) => return refuse(&e, Some(&site)),
    };

    let deadline = Instant::now() + SESSION_FOR;
    let mut listening: HashMap<String, (policy::Frame, u64)> = HashMap::new();
    let mut step: &str = "number";
    let mut picked: Option<(BoxView, policy::Frame, u64)> = None;
    let (mut filled, mut maybe, mut counted): (Vec<String>, bool, bool) = (vec![], false, false);
    let mut ended = "";
    let mut round = 0u32;
    'form: loop {
        if Instant::now() >= deadline {
            ended = "time ran out";
            break;
        }
        if fill::main_doc(app, label).map(|(d, _)| d).as_deref() != Some(doc.as_str()) {
            ended = "the page changed";
            break;
        }
        // Listen in every frame, new ones too.
        if round % 4 == 0 {
            for f in fill::scan(app, label, "card").unwrap_or_default() {
                if !listening.contains_key(&f.doc) && fill::pick_listen(app, label, &f.doc, &f.origin, true).is_ok() {
                    listening.insert(f.doc.clone(), (f, 0));
                }
            }
        }
        round += 1;
        let mut gone = vec![];
        for (d, (f, last)) in listening.iter_mut() {
            match fill::picked(app, label, d, &f.origin) {
                Ok(Some(p)) if p.n > *last => {
                    *last = p.n;
                    let v = judge(&top, f, p.kind.as_deref(), step, &card.limits.allowed_sites, rand_hex(6));
                    picked = Some((v.clone(), f.clone(), p.n));
                    session.set(|s| { s.picked = Some(v); s.note.clear(); });
                }
                Ok(_) => {}
                Err(_) => gone.push(d.clone()),
            }
        }
        for d in gone {
            listening.remove(&d);
        }
        let Ok(act) = acts.recv_timeout(POLL) else { continue };
        match act {
            Act::Done => break 'form,
            Act::Skip => match next_step(step, None) {
                Some(n) => {
                    step = n;
                    picked = None;
                    session.set(|s| { s.step = n.into(); s.step_name = step_name(n); s.picked = None; s.note.clear(); });
                }
                None => break 'form,
            },
            Act::Fill(id) => {
                // Only the box the user is looking at.
                let Some((v, f, n)) = picked.clone().filter(|(v, _, _)| v.id == id && v.refused.is_none()) else { continue };
                if let Err(e) = scripted::check(app, label, &top, &origins(&[&f])) {
                    session.set(|s| s.note = e);
                    continue;
                }
                // One use, counted before the first box gets anything.
                if !counted {
                    if let Err(e) = count_use(&ask, &top.host, &month, (y, m)) {
                        ended = "the card's limits changed";
                        eprintln!("[vault] guided fill stopped: {e}");
                        break 'form;
                    }
                    counted = true;
                    arm_card(card);
                }
                let plan = json!({ "n": n, "step": if step == "expYear" { "exp" } else { step }, "half": step, "values": values_for(card, step) });
                let mut got = Filled::default();
                let r = fill::fill_picked(app, label, &f.doc, &f.origin, &plan);
                let why = match &r { Ok(r) => r.why.clone(), Err(e) => e.clone() };
                got.add(r);
                maybe |= got.unsure;
                match got.kinds.first().cloned() {
                    Some(k) => {
                        note_vault(actor, "fill", &item, Some(&v.site), Some(&amount_txt), Some(&format!("guided: {k}")), LedgerDecision::Allowed, now_ms());
                        filled.push(k.clone());
                        picked = None;
                        let next = next_step(step, Some(k.as_str()).filter(|_| step == "exp"));
                        let all = filled.clone();
                        match next {
                            Some(n) => {
                                step = n;
                                session.set(|s| { s.step = n.into(); s.step_name = step_name(n); s.picked = None; s.note.clear(); s.done = all; });
                            }
                            None => break 'form,
                        }
                    }
                    None => session.set(|s| s.note = if why.is_empty() { "The page did not take it. Click the box again.".into() } else { sentence(&why) }),
                }
            }
        }
    }
    for (d, (f, _)) in &listening {
        let _ = fill::pick_listen(app, label, d, &f.origin, false);
    }
    if !filled.is_empty() || maybe {
        lock.keep();
    } else if counted {
        uncount_use(&ask, &month);
    }
    drop(session);
    let ok = filled.iter().any(|k| k == "number");
    let want: Vec<String> = ["number", "exp", "csc"].iter().map(|s| s.to_string()).collect();
    let half = filled.iter().any(|k| k == "expMonth") && filled.iter().any(|k| k == "expYear");
    let empty: Vec<String> = want.into_iter().filter(|k| !filled.contains(k) && !(k == "exp" && half)).collect();
    let reason = match (ok, ended) {
        (true, _) => fill_reason(&filled, &empty),
        (false, "") => "the user stopped before the card number was filled".into(),
        (false, e) => format!("nothing usable was filled: {e}"),
    };
    let _ = app.emit("vault-changed", ());
    Ok(card_result(ok, filled, &empty, &reason))
}

fn sentence(s: &str) -> String {
    let mut c = s.chars();
    let first = c.next().map(|f| f.to_uppercase().collect::<String>()).unwrap_or_default();
    format!("{first}{}{}", c.as_str(), if s.ends_with('.') { "" } else { "." })
}

// ---------------------------------------------------------------- Even's own window

/// The guided fill going on now, for the bar above the page.
#[tauri::command]
pub async fn vault_guided_state() -> Option<GuidedView> {
    state()
}

/// The user's buttons: "fill" (with the box they see), "skip", "done".
#[tauri::command]
pub async fn vault_guided_act(action: String, id: Option<String>) -> Result<bool, String> {
    let a = match (action.as_str(), id) {
        ("fill", Some(id)) => Act::Fill(id),
        ("skip", _) => Act::Skip,
        ("done", _) => Act::Done,
        _ => return Err("unknown action".into()),
    };
    Ok(act(a))
}

/// "Fill on this page" in the Vault screen. The vault must be unlocked, and
/// the user says what they are paying, so the card's limits count.
#[tauri::command]
pub async fn vault_guided_start(app: AppHandle, card_id: String, amount: String, currency: String, merchant: String) -> Result<Value, String> {
    require_unlocked()?;
    crate::offmain::run(move || {
        let label = crate::bridge::active_label(&app).map_err(|_| "Open the payment page in Even's browser first.")?;
        run(&app, None, &label, CardFillReq { card_id, amount: Value::String(amount), currency, merchant, guided: true })
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(origin: &str, main: bool, anc: &[&str]) -> policy::Frame {
        policy::Frame { doc: "d".into(), origin: origin.into(), main, ancestors: anc.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn the_box_names_its_own_site() {
        let top = Origin::parse("https://shop.example.com").unwrap();
        let shop = "https://shop.example.com";
        let j = |f: policy::Frame, kind: Option<&str>, step: &str| judge(&top, &f, kind, step, &[], "x".into());
        let v = j(frame(shop, true, &[]), Some("number"), "number");
        assert!(v.known && v.refused.is_none() && v.looks_like.is_none() && v.site == shop);
        assert!(j(frame("https://js.stripe.com", false, &[shop]), None, "number").known);
        // An unknown provider is shown as such; the user decides.
        let v = j(frame("https://fields.newpay.example", false, &[shop]), None, "number");
        assert!(!v.known && v.refused.is_none() && v.site == "https://fields.newpay.example");
        // Never: plain http, a page without an address, a frame of another page.
        for f in [frame("http://fields.newpay.example", false, &[shop]), frame("null", false, &[shop]), frame("https://js.stripe.com", false, &["https://other.example"]), frame("https://js.stripe.com", false, &[])] {
            let v = j(f, Some("number"), "number");
            assert!(v.refused.is_some() && !v.known, "{v:?}");
        }
        assert_eq!(j(frame(shop, true, &[]), Some("csc"), "number").looks_like.as_deref(), Some("security code"));
        assert!(j(frame(shop, true, &[]), Some("expMonth"), "exp").looks_like.is_none());
    }

    #[test]
    fn steps_go_one_by_one_and_each_gets_only_its_own_value() {
        assert_eq!(next_step("number", Some("number")), Some("exp"));
        assert_eq!(next_step("exp", Some("expMonth")), Some("expYear"));
        assert_eq!(next_step("exp", Some("exp")), Some("csc"));
        assert_eq!(next_step("expYear", None), Some("csc"));
        assert_eq!(next_step("csc", None), Some("name"));
        assert_eq!(next_step("name", None), None);
        let card = Card {
            id: "c".into(), label: "T".into(), number: "4242424242424242".into(), exp_month: 12, exp_year: 2034, cvc: "987".into(), name: "Ann".into(),
            billing: Default::default(), limits: Limits::default(), usage: Default::default(), created_ms: 0, recheck: false,
        };
        assert_eq!(values_for(&card, "number"), json!({ "number": "4242424242424242" }));
        assert_eq!(values_for(&card, "csc"), json!({ "csc": "987" }));
        assert_eq!(values_for(&card, "expYear"), json!({ "expMonth": "12", "expYear": "2034" }));
    }

    /// An agent can ask, and that is all.
    #[test]
    fn an_agent_cannot_take_part() {
        let src = include_str!("guided.rs");
        let run = &src[src.find("pub fn run(").unwrap()..src.find("// ---------------------------------------------------------------- Even's own window").unwrap()];
        let at = |w: &str| run.find(w).unwrap_or_else(|| panic!("{w}"));
        assert!(run.contains("\"\", DESK_GATE)") && !run.contains("grants::"), "asked at the desk, every time");
        assert!(at("policy::check_use(") < at("gates::register(") && at("scripted::check(") < at("gates::register("));
        assert!(at("gates::register(") < at("Running::start(") && at("Running::start(") < at("TabLock::take("), "closed to agents, then locked");
        assert!(at("TabLock::take(") < at("count_use(") && at("count_use(") < at("fill_picked(") && at("arm_card(") < at("fill_picked("));
        // Every way an agent has into a tab looks here first.
        let input = include_str!("../input.rs");
        let ready = &input[input.find("fn ready(").unwrap()..];
        assert!(ready[..ready.find("\n}\n").unwrap()].contains("guided::busy(label)"));
        // And no bridge route reaches the buttons.
        assert!(!include_str!("../bridge.rs").contains("vault_guided_act") && !include_str!("../bridge.rs").contains("guided::act"));
    }

    #[test]
    fn the_session_is_closed_to_others_only_while_it_runs() {
        assert!(!busy("t-guided"));
        let (tx, rx) = std::sync::mpsc::channel();
        let view = GuidedView { label: "t-guided".into(), card: "c".into(), site: "s".into(), amount: "1".into(), step: "number".into(), step_name: "card number".into(), done: vec![], picked: None, note: String::new() };
        *live().lock().unwrap() = Some(Live { view, tx });
        assert!(busy("t-guided") && !busy("t-other"));
        assert!(act(Act::Skip) && rx.recv().unwrap() == Act::Skip);
        *live().lock().unwrap() = None;
        assert!(!busy("t-guided") && !act(Act::Done));
    }
}
