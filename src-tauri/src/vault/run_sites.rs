//! "Allow for this run": codes and saved passwords.
//!
//! The first time a run wants a code or password on a site, the user is
//! asked. After that the same run may use that site without asking until the
//! run ends. A run is one run token (run_tokens.rs), never a name or an id
//! the caller sends, so nobody can borrow another run's answer.
//!
//! It asks again when the run wants a different saved account on the site, and
//! when an agent has run its own scripts on the site since the answer.

use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, PartialEq)]
struct Allowed {
    run: String,
    site: String,
    /// The saved login, or "" for a one-time code.
    account: String,
    at: i64,
}

#[derive(Default)]
pub(super) struct RunSites(Vec<Allowed>);

impl RunSites {
    /// May `run` use `account` on `site` without asking? `scripted_since` says
    /// whether an agent script ran on the site at or after a moment.
    pub(super) fn allowed(&self, run: &str, site: &str, account: &str, scripted_since: impl Fn(i64) -> bool) -> bool {
        !run.is_empty()
            && self
                .0
                .iter()
                .any(|a| a.run == run && a.site == site && (account.is_empty() || a.account == account) && !scripted_since(a.at))
    }
    pub(super) fn allow(&mut self, run: &str, site: &str, account: &str, at: i64) {
        if run.is_empty() || site.is_empty() {
            return;
        }
        self.0.retain(|a| !(a.run == run && a.site == site && a.account == account));
        self.0.push(Allowed { run: run.into(), site: site.into(), account: account.into(), at });
    }
    pub(super) fn forget_run(&mut self, run: &str) {
        self.0.retain(|a| a.run != run);
    }
}

pub(super) fn global() -> std::sync::MutexGuard<'static, RunSites> {
    static R: OnceLock<Mutex<RunSites>> = OnceLock::new();
    R.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_covers_one_run_one_site_and_one_account() {
        let mut r = RunSites::default();
        let quiet = |_: i64| false;
        assert!(!r.allowed("run1", "shop.example", "ann", quiet), "the first time asks");
        r.allow("run1", "shop.example", "ann", 100);
        assert!(r.allowed("run1", "shop.example", "ann", quiet));
        assert!(r.allowed("run1", "shop.example", "", quiet), "the code for the sign-in just approved");
        assert!(!r.allowed("run1", "shop.example", "bob", quiet), "another account asks again");
        assert!(!r.allowed("run1", "bank.example", "ann", quiet), "another site asks");
        assert!(!r.allowed("run2", "shop.example", "ann", quiet), "another run asks");
        // A code alone never allows a password.
        r.allow("run3", "shop.example", "", 100);
        assert!(r.allowed("run3", "shop.example", "", quiet) && !r.allowed("run3", "shop.example", "ann", quiet));
        // Scripts run on the site after the answer: ask again.
        assert!(!r.allowed("run1", "shop.example", "ann", |at| at <= 150));
        r.forget_run("run1");
        assert!(!r.allowed("run1", "shop.example", "ann", quiet), "ends with the run");
        // No proven run, no memory of an answer.
        r.allow("", "shop.example", "ann", 1);
        assert!(!r.allowed("", "shop.example", "ann", quiet));
    }

    #[test]
    fn a_finished_run_loses_its_answers() {
        let t = crate::even_agents::run_tokens::mint("run-sites-test").unwrap();
        let (_, run) = crate::even_agents::run_tokens::run_for_token(t.value()).unwrap();
        global().allow(&run, "shop.example", "ann", 1);
        assert!(global().allowed(&run, "shop.example", "ann", |_| false));
        drop(t);
        assert!(!global().allowed(&run, "shop.example", "ann", |_| false));
    }
}
