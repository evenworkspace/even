//! Scoped, expiring grants for card payments.
//!
//! An approval is never a blank cheque. It becomes a grant bound to one agent,
//! one card, one site, one currency and a per-use amount cap, with a use count
//! and an expiry:
//! - "Approve this payment": one use, consumed at once.
//! - "Allow 15 min": up to `SESSION_USES` payments by the same agent with the
//!   same card on the same site, each at most the approved amount, for
//!   `SESSION_TTL_MS`. The card's own limits are still checked on every use,
//!   and an agent script on the payment's sites since the approval ends it.
//!
//! Grants live in memory only (a restart revokes them all), are listed in the
//! Vault screen, can be revoked there without unlocking, and every issue, use,
//! revoke and expiry is written to the audit ledger.

use std::sync::Mutex;

pub const SESSION_TTL_MS: i64 = 15 * 60 * 1000;
pub const SESSION_USES: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub id: String,
    /// Audit actor of the agent (stable per agent/run).
    pub actor: String,
    /// Display name of the agent.
    pub agent: String,
    pub item_id: String,
    pub item_label: String,
    /// Host the payment page was on.
    pub site: String,
    pub currency: String,
    /// Largest amount (minor units) one use may fill for.
    pub cap: u64,
    pub uses_left: u32,
    pub expires_ms: i64,
    pub created_ms: i64,
}

/// What one card use asks for.
pub struct Want<'a> {
    pub actor: &'a str,
    pub item_id: &'a str,
    pub site: &'a str,
    pub currency: &'a str,
    pub amount: u64,
}

#[derive(Default)]
pub struct Grants {
    list: Vec<Grant>,
}

impl Grants {
    pub fn issue(&mut self, g: Grant) -> Grant {
        self.list.push(g.clone());
        g
    }

    /// Use one matching grant. Returns it (with uses left after this one).
    /// `scripted`: did an agent run a script on this payment's sites at or
    /// after that time? Then the grant no longer speaks for the page.
    pub fn take(&mut self, w: &Want, now: i64, scripted: impl Fn(i64) -> bool) -> Option<Grant> {
        let i = self.list.iter().position(|g| {
            g.expires_ms > now
                && g.uses_left > 0
                && !scripted(g.created_ms)
                && g.actor == w.actor
                && g.item_id == w.item_id
                && g.site.eq_ignore_ascii_case(w.site)
                && g.currency == w.currency
                && w.amount <= g.cap
        })?;
        self.list[i].uses_left -= 1;
        let g = self.list[i].clone();
        if g.uses_left == 0 {
            self.list.remove(i);
        }
        Some(g)
    }

    pub fn revoke(&mut self, id: &str) -> Option<Grant> {
        let i = self.list.iter().position(|g| g.id == id)?;
        Some(self.list.remove(i))
    }

    /// Drop expired grants; returns them so the caller can audit "expire".
    pub fn prune(&mut self, now: i64) -> Vec<Grant> {
        let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.list).into_iter().partition(|g| g.expires_ms <= now);
        self.list = keep;
        gone
    }

    pub fn active(&self) -> Vec<Grant> {
        self.list.clone()
    }

    /// Revoke everything for one card (deleted or edited).
    pub fn revoke_item(&mut self, item_id: &str) -> Vec<Grant> {
        let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.list).into_iter().partition(|g| g.item_id == item_id);
        self.list = keep;
        gone
    }
}

pub fn global() -> &'static Mutex<Grants> {
    static G: std::sync::OnceLock<Mutex<Grants>> = std::sync::OnceLock::new();
    G.get_or_init(|| Mutex::new(Grants::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(id: &str, uses: u32, expires: i64) -> Grant {
        Grant {
            id: id.into(),
            actor: "agent:a".into(),
            agent: "Nova".into(),
            item_id: "card1".into(),
            item_label: "Test Visa 4242".into(),
            site: "shop.example".into(),
            currency: "USD".into(),
            cap: 5_000,
            uses_left: uses,
            expires_ms: expires,
            created_ms: 0,
        }
    }

    fn want(amount: u64) -> Want<'static> {
        Want { actor: "agent:a", item_id: "card1", site: "shop.example", currency: "USD", amount }
    }

    #[test]
    fn a_grant_is_bound_to_agent_card_site_currency_and_cap() {
        let mut g = Grants::default();
        g.issue(grant("g1", 3, 1_000));
        assert!(g.take(&Want { actor: "agent:b", ..want(100) }, 0, |_| false).is_none(), "other agent");
        assert!(g.take(&Want { item_id: "card2", ..want(100) }, 0, |_| false).is_none(), "other card");
        assert!(g.take(&Want { site: "evil.example", ..want(100) }, 0, |_| false).is_none(), "other site");
        assert!(g.take(&Want { currency: "EUR", ..want(100) }, 0, |_| false).is_none(), "other currency");
        assert!(g.take(&want(5_001), 0, |_| false).is_none(), "over the cap");
        assert_eq!(g.take(&want(5_000), 0, |_| false).unwrap().uses_left, 2);
    }

    /// Finding 5 of the second review: a script on the site after the approval
    /// ends what the approval covered.
    #[test]
    fn a_script_on_the_site_since_then_asks_again() {
        let mut g = Grants::default();
        g.issue(Grant { created_ms: 100, ..grant("g", 3, 9_000) });
        let script_at = |t: i64| move |since: i64| t >= since;
        assert!(g.take(&want(1), 200, script_at(150)).is_none(), "ran after the approval");
        assert!(g.take(&want(1), 200, script_at(50)).is_some(), "ran before it, and the prompt said so");
    }

    #[test]
    fn grants_run_out_expire_and_revoke() {
        let mut g = Grants::default();
        g.issue(grant("once", 1, 1_000));
        assert!(g.take(&want(1), 0, |_| false).is_some());
        assert!(g.take(&want(1), 0, |_| false).is_none(), "one use only");
        assert!(g.active().is_empty());

        g.issue(grant("old", 3, 1_000));
        assert!(g.take(&want(1), 1_000, |_| false).is_none(), "expired at the deadline");
        assert_eq!(g.prune(1_000).len(), 1);
        assert!(g.active().is_empty());

        g.issue(grant("r", 3, 9_000));
        assert!(g.revoke("r").is_some());
        assert!(g.take(&want(1), 0, |_| false).is_none());

        g.issue(grant("x", 3, 9_000));
        assert_eq!(g.revoke_item("card1").len(), 1);
        assert!(g.active().is_empty());
    }
}
