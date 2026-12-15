//! Pages an agent has run its own scripts on.
//!
//! Locking a tab after a fill is not enough on its own: a script that ran
//! BEFORE the fill can leave a listener behind that reads the field the moment
//! Even types into it. So Even remembers every page where an agent's script
//! ran, and fills no card, code, password or saved details into it until the
//! page has been replaced by a fresh one.
//!
//! What counts as the same page: a new document has a new random id (made in
//! Even's isolated world) and a new commit number. A page that comes back from
//! the back/forward cache keeps its id, so it is still remembered. A script
//! reaches every same-origin frame of its page, so the whole tab counts.
//!
//! Other tabs: Even's tabs have no `window.opener` link to each other, but
//! pages of one site can pass messages and share storage, so a scripted page
//! of the same site in another tab also blocks the fill until that tab is
//! reloaded or closed. Native pop-up windows DO keep a link to their opener,
//! and a script can hide in one while the tab reloads; while such a pop-up is
//! open, a reloaded page still counts as scripted.
//!
//! What a reload cannot undo: whatever the script stored (localStorage,
//! cookies, caches, a service worker of the site itself). Even notes that the
//! site was scripted in the approval prompt and asks again for codes and
//! passwords (`site_scripted_since`).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use tauri::{AppHandle, Url};

use super::policy::Origin;

#[derive(Clone, Debug, PartialEq)]
struct Mark {
    /// Commit number of the page in its tab.
    commit: u64,
    /// The page's document id, where Even has one (fill.rs).
    doc: Option<String>,
    origin: Option<Origin>,
}

#[derive(Default, Debug)]
struct Tab {
    commit: u64,
    /// Agent scripts running right now.
    running: u32,
    marks: Vec<Mark>,
    /// A native pop-up was opened from this tab and may still be there.
    popup: bool,
    /// A script and a pop-up were in this tab together.
    reach: bool,
}

impl Tab {
    fn scripted(&self, doc: Option<&str>) -> bool {
        self.marks.iter().any(|m| m.commit == self.commit || (doc.is_some() && m.doc.as_deref() == doc))
    }
    fn mark(&mut self, commit: u64, doc: Option<String>, origin: Option<Origin>) {
        let m = Mark { commit, doc, origin };
        if !self.marks.contains(&m) {
            self.marks.push(m);
        }
        // WebKit keeps a handful of pages alive for back/forward; this is
        // far more than it can bring back.
        if self.marks.len() > 200 {
            self.marks.remove(0);
        }
    }
}

#[derive(Default)]
pub(super) struct Registry {
    tabs: HashMap<String, Tab>,
    /// Site -> when an agent last ran a script there (ms).
    sites: HashMap<String, i64>,
}

impl Registry {
    fn begin(&mut self, label: &str, doc: Option<String>, origin: Option<Origin>, now: i64) {
        if let Some(o) = &origin {
            self.sites.insert(o.site(), now);
        }
        let t = self.tabs.entry(label.to_string()).or_default();
        t.running += 1;
        t.reach |= t.popup;
        t.mark(t.commit, doc, origin);
    }

    /// A script can go on for a while: the time it ended counts too.
    fn seen(&mut self, origin: Option<&Origin>, now: i64) {
        if let Some(o) = origin {
            self.sites.insert(o.site(), now);
        }
    }

    fn end(&mut self, label: &str, doc: Option<String>, origin: Option<Origin>, clean: bool) {
        let Some(t) = self.tabs.get_mut(label) else { return };
        t.running = t.running.saturating_sub(1);
        t.mark(t.commit, doc, origin.clone());
        if !clean {
            // No answer: the script may still run, on this page or the next.
            t.mark(t.commit + 1, None, origin);
        }
    }

    /// The tab's main page was replaced. Returns true when a pop-up that could
    /// reach the old page may reach the new one too; the caller then checks
    /// whether one is still open (`popups_gone`).
    fn commit(&mut self, label: &str, origin: Option<Origin>) -> bool {
        let t = self.tabs.entry(label.to_string()).or_default();
        t.commit += 1;
        if t.reach {
            t.mark(t.commit, None, origin);
        }
        t.reach
    }

    fn popups_gone(&mut self, label: &str, commit: u64) {
        if let Some(t) = self.tabs.get_mut(label) {
            if t.commit == commit {
                t.popup = false;
                t.reach = false;
                t.marks.retain(|m| m.commit != commit || m.doc.is_some());
            }
        }
    }

    fn popup(&mut self, label: &str) {
        let t = self.tabs.entry(label.to_string()).or_default();
        t.popup = true;
        t.reach |= t.scripted(None) || t.running > 0;
    }

    /// Why nothing may be filled in `label` now, if so. `doc_of` gives the
    /// document showing in a tab. `targets`: the top page and every frame
    /// that would receive something.
    fn refusal(&self, label: &str, top: &Origin, targets: &[Origin], doc_of: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        if let Some(t) = self.tabs.get(label) {
            if t.running > 0 {
                return Some("an agent script is still running in this tab; wait for it to finish, reload the tab, then fill".into());
            }
            if t.scripted(doc_of(label).as_deref()) {
                return Some(if t.reach { POPUP_MSG.into() } else { SCRIPTED_MSG.into() });
            }
        }
        let site = top.site();
        let mut others: Vec<&str> = self
            .tabs
            .iter()
            .filter(|(l, _)| l.as_str() != label)
            .filter(|(l, t)| {
                let same = |m: &&Mark| m.origin.as_ref().is_none_or(|o| o.site() == site || targets.contains(o));
                if !t.marks.iter().any(|m| same(&m)) {
                    return false;
                }
                let doc = if t.marks.iter().any(|m| m.doc.is_some()) { doc_of(l) } else { None };
                t.running > 0 || t.marks.iter().filter(same).any(|m| m.commit == t.commit || (doc.is_some() && m.doc == doc))
            })
            .map(|(l, _)| l.as_str())
            .collect();
        others.sort();
        (!others.is_empty()).then(|| {
            format!(
                "an agent ran its own scripts on this site in another tab or app ({}), and pages of one site can talk to each other. \
                 Reload or close that one (browser_reload with its tabId), then fill",
                others.join(", ")
            )
        })
    }
}

const SCRIPTED_MSG: &str = "an agent ran its own scripts on this page (browser_eval), and such a script could read what Even fills in. \
                            Reload the tab first (browser_reload), then fill BEFORE running any page script. browser_click, \
                            browser_type, browser_press_key and browser_info are fine to use in between";
const POPUP_MSG: &str = "an agent ran its own scripts on this page while it had a pop-up window, and a script can hide in the pop-up. \
                         Ask the user to close the pop-up, reload the tab (browser_reload), then fill before running any page script";

fn reg() -> std::sync::MutexGuard<'static, Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// One agent script, from before it is sent until after it answered.
pub(crate) struct Run {
    label: String,
    origin: Option<Origin>,
    done: bool,
}

/// An agent script is about to run in `label`, which shows `url`.
pub(crate) fn begin(app: &AppHandle, label: &str, url: Option<&Url>) -> Run {
    let origin = url.and_then(|u| Origin::parse(u.as_str()));
    let doc = super::fill::main_doc(app, label).map(|(d, _)| d);
    reg().begin(label, doc, origin.clone(), super::now_ms());
    Run { label: label.to_string(), origin, done: false }
}

impl Run {
    /// The script answered (`clean`), or it did not and may still be running.
    pub(crate) fn finish(mut self, app: &AppHandle, clean: bool) {
        let now = super::fill::main_doc(app, &self.label);
        let origin = now.as_ref().and_then(|(_, o)| Origin::parse(o)).or_else(|| self.origin.clone());
        let mut r = reg();
        r.seen(origin.as_ref(), super::now_ms());
        r.end(&self.label, now.map(|(d, _)| d), origin, clean);
        drop(r);
        self.done = true;
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if !self.done {
            let mut r = reg();
            r.seen(self.origin.as_ref(), super::now_ms());
            r.end(&self.label, None, self.origin.clone(), false);
        }
    }
}

/// A tab or app loaded a new main page (nbrowser.rs, napp.rs).
pub(crate) fn committed<R: tauri::Runtime>(webview: &tauri::Webview<R>, url: &Url) {
    let label = webview.label().to_string();
    let (reached, commit) = {
        let mut r = reg();
        let reached = r.commit(&label, Origin::parse(url.as_str()));
        (reached, r.tabs.get(&label).map(|t| t.commit).unwrap_or(0))
    };
    if reached {
        super::fill::if_no_popups(webview, move || reg().popups_gone(&label, commit));
    }
}

/// A native pop-up opened from `label`.
pub(crate) fn popup_opened(label: &str) {
    reg().popup(label);
}

pub(crate) fn forget(label: &str) {
    reg().tabs.remove(label);
}

/// Refuse when an agent's script could see a fill into this tab.
pub(super) fn check(app: &AppHandle, label: &str, top: &Origin, targets: &[Origin]) -> Result<(), String> {
    let labels: Vec<String> = reg().tabs.iter().filter(|(_, t)| !t.marks.is_empty()).map(|(l, _)| l.clone()).collect();
    // Asked without holding the lock: it waits for the main thread, which may
    // be in `committed`.
    let docs: HashMap<String, Option<String>> =
        labels.into_iter().map(|l| { let d = super::fill::main_doc(app, &l).map(|(d, _)| d); (l, d) }).collect();
    match reg().refusal(label, top, targets, &|l| docs.get(l).cloned().flatten()) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// Did an agent run a script on this site (any tab) at or after `since`?
pub(super) fn site_scripted_since(site: &str, since: i64) -> bool {
    reg().sites.get(site).is_some_and(|t| *t >= since)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(s: &str) -> Origin {
        Origin::parse(s).unwrap()
    }
    const SHOP: &str = "https://shop.example";

    fn refused(r: &Registry, label: &str, docs: &[(&str, &str)]) -> Option<String> {
        let map: HashMap<String, String> = docs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        r.refusal(label, &o(SHOP), &[o(SHOP), o("https://js.stripe.com")], &|l| map.get(l).cloned())
    }
    fn script(r: &mut Registry, label: &str, doc: &str, at: &str) {
        r.begin(label, Some(doc.into()), Some(o(at)), 10);
        r.end(label, Some(doc.into()), Some(o(at)), true);
    }

    #[test]
    fn a_scripted_page_gets_nothing_until_it_is_reloaded() {
        let mut r = Registry::default();
        r.commit("tab-1", Some(o(SHOP)));
        assert!(refused(&r, "tab-1", &[("tab-1", "d1")]).is_none());
        script(&mut r, "tab-1", "d1", SHOP);
        let why = refused(&r, "tab-1", &[("tab-1", "d1")]).expect("refused");
        assert!(why.contains("browser_reload") && why.contains("BEFORE"), "tells the agent what to do: {why}");
        // Still refused when Even cannot read the page's id.
        assert!(refused(&r, "tab-1", &[]).is_some());
        r.commit("tab-1", Some(o(SHOP)));
        assert!(refused(&r, "tab-1", &[("tab-1", "d2")]).is_none());
        // Back to the old page from the back/forward cache: same document.
        r.commit("tab-1", Some(o(SHOP)));
        assert!(refused(&r, "tab-1", &[("tab-1", "d1")]).is_some());
    }

    #[test]
    fn a_running_or_unanswered_script_blocks_the_next_page_too() {
        let mut r = Registry::default();
        r.begin("tab-1", Some("d1".into()), Some(o(SHOP)), 1);
        r.commit("tab-1", Some(o(SHOP)));
        assert!(refused(&r, "tab-1", &[("tab-1", "d2")]).unwrap().contains("still running"));
        r.end("tab-1", Some("d2".into()), Some(o(SHOP)), true);
        assert!(refused(&r, "tab-1", &[("tab-1", "d2")]).is_some(), "it may have run on either page");
        r.commit("tab-1", Some(o(SHOP)));
        assert!(refused(&r, "tab-1", &[("tab-1", "d3")]).is_none());
        // Timed out: the page it is on and the next one both count.
        r.begin("tab-1", Some("d3".into()), Some(o(SHOP)), 1);
        r.end("tab-1", None, Some(o(SHOP)), false);
        r.commit("tab-1", Some(o(SHOP)));
        assert!(refused(&r, "tab-1", &[("tab-1", "d4")]).is_some());
        r.commit("tab-1", Some(o(SHOP)));
        assert!(refused(&r, "tab-1", &[("tab-1", "d5")]).is_none());
    }

    #[test]
    fn a_scripted_tab_of_the_same_site_blocks_the_others_until_reloaded() {
        let mut r = Registry::default();
        for l in ["tab-1", "tab-2", "tab-3"] {
            r.commit(l, Some(o(SHOP)));
        }
        script(&mut r, "tab-2", "d2", "https://www.shop.example");
        let why = refused(&r, "tab-1", &[("tab-1", "d1"), ("tab-2", "d2")]).expect("refused");
        assert!(why.contains("tab-2"));
        // Another site's scripted tab is no reason to refuse.
        r.commit("tab-2", Some(o("https://other.example")));
        script(&mut r, "tab-3", "d3", "https://news.example");
        assert!(refused(&r, "tab-1", &[("tab-1", "d1"), ("tab-2", "x"), ("tab-3", "d3")]).is_none());
        // Except the very origin whose frame would take the card.
        script(&mut r, "tab-3", "d3", "https://js.stripe.com");
        assert!(refused(&r, "tab-1", &[("tab-1", "d1"), ("tab-3", "d3")]).is_some());
        r.tabs.remove("tab-3");
        assert!(refused(&r, "tab-1", &[("tab-1", "d1")]).is_none());
    }

    #[test]
    fn a_popup_carries_the_script_over_a_reload() {
        for popup_first in [true, false] {
            let mut r = Registry::default();
            r.commit("tab-1", Some(o(SHOP)));
            if popup_first {
                r.popup("tab-1");
            }
            script(&mut r, "tab-1", "d1", SHOP);
            if !popup_first {
                r.popup("tab-1");
            }
            assert!(r.commit("tab-1", Some(o(SHOP))), "the caller must look for open pop-ups");
            assert!(refused(&r, "tab-1", &[("tab-1", "d2")]).unwrap().contains("pop-up"));
            // Closed, then reloaded: clean again.
            assert!(r.commit("tab-1", Some(o(SHOP))));
            let c = r.tabs["tab-1"].commit;
            r.popups_gone("tab-1", c);
            assert!(refused(&r, "tab-1", &[("tab-1", "d3")]).is_none(), "{popup_first}");
        }
        // A pop-up with no agent script anywhere changes nothing.
        let mut r = Registry::default();
        r.popup("tab-1");
        assert!(!r.commit("tab-1", Some(o(SHOP))));
        assert!(refused(&r, "tab-1", &[]).is_none());
    }

    #[test]
    fn a_scripted_site_is_remembered_after_the_reload() {
        let label = "tab-sites-test";
        reg().begin(label, None, Some(o("https://a.scripted-site.example")), 500);
        forget(label);
        assert!(site_scripted_since("scripted-site.example", 0));
        assert!(!site_scripted_since("scripted-site.example", 501));
    }

    /// Every way an agent's own script reaches a page is counted.
    #[test]
    fn agent_scripts_only_run_through_the_counted_route() {
        let bridge = include_str!("../bridge.rs");
        for route in ["\"/eval\" => {", "\"/app/eval\" => {", "\"executeScript\" => {", "\"pasteInIntercomTextbox\" => {"] {
            let at = bridge.find(route).unwrap_or_else(|| panic!("{route}"));
            let body = &bridge[at..at + 900];
            let end = body[route.len()..].find("\" => ").map(|i| i + route.len()).unwrap_or(body.len());
            assert!(body[..end].contains("agent_script("), "{route}");
            assert!(!body[..end].contains("eval_json("), "{route}");
        }
        let f = &bridge[bridge.find("pub(crate) fn agent_script(").unwrap()..];
        let f = &f[..f.find("\n}\n").unwrap()];
        assert!(f.find("scripted::begin").unwrap() < f.find("eval_block").unwrap(), "mark first, then look at the lock");
        assert!(f.find("eval_block").unwrap() < f.find("eval_raw(app, label, &wrapped)").unwrap());
        assert!(f.contains("agent_may_act") && f.contains("script_guard"));
    }
}
