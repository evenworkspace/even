//! Which phones and Telegram chats may answer the approvals only a person may
//! give (a card, saved details, a stored key, wider helper access).
//!
//! Pairings live in plain files (`~/.even/pager.json`, `telegram.json`) that
//! any program running as the user can edit, so an agent could write a
//! pairing of its own there and approve itself after the next start. The list
//! of approvers is therefore kept INSIDE the encrypted vault, as fingerprints
//! that cover the pairing's own secrets. Only Even's pairing screens add to
//! it, and those screens are closed to agents (data-even-private).
//!
//! A phone paired before this list existed is not on it: it keeps answering
//! ordinary approvals, and the user can allow it for the rest with one click
//! in Settings.

use sha2::{Digest, Sha256};

use super::model::VaultData;

fn digest(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_be_bytes());
        h.update(p);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn phone(pairing_id: &str, key: &[u8; 32], desktop_secret: &str) -> String {
    digest(&[b"phone", pairing_id.as_bytes(), key, desktop_secret.as_bytes()])
}

pub fn telegram(token: &str, chat_id: i64) -> String {
    digest(&[b"telegram", token.as_bytes(), &chat_id.to_be_bytes()])
}

pub(super) fn add(v: &mut VaultData, id: &str) {
    if !v.approvers.iter().any(|a| a == id) {
        v.approvers.push(id.to_string());
    }
}

pub fn trust(id: &str) -> Result<(), String> {
    super::with_vault(true, |v| {
        add(v, id);
        Ok(())
    })
}

pub fn forget(id: &str) {
    if super::store::vault_file_exists() {
        let _ = super::with_vault(true, |v| {
            v.approvers.retain(|a| a != id);
            Ok(())
        });
    }
}

/// Fails closed: no vault, a locked vault or an unknown id is a "no".
pub fn trusted(id: &str) -> bool {
    super::store::vault_file_exists() && super::with_vault(false, |v| Ok(v.approvers.iter().any(|a| a == id))).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edited_pairing_is_a_different_approver() {
        let mut v = VaultData::default();
        let real = phone("p1", &[1; 32], "s");
        add(&mut v, &real);
        add(&mut v, &real);
        assert_eq!(v.approvers.len(), 1);
        // Same pairing id with a key of the agent's choosing, as a forged
        // pager-secrets.json would give.
        for forged in [phone("p1", &[2; 32], "s"), phone("p1", &[1; 32], "other"), phone("p2", &[1; 32], "s")] {
            assert!(!v.approvers.contains(&forged));
        }
        let chat = telegram("1:tok", 42);
        assert_ne!(chat, telegram("1:tok", 43), "another chat id in telegram.json");
        assert_ne!(chat, telegram("2:tok", 42), "another bot");
    }
}
