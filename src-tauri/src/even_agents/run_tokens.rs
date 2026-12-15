//! Per-run agent authentication tokens (WP16, closes release blocker B2).
//!
//! Before this module, a bridge caller proved it was a granted agent by sending
//! its install id in `X-Even-Agent-Install`. That id is NOT a secret: it is
//! world-readable in `~/.even/agent-packages/.../install.json` and rides in every
//! agent process's environment. Any local process could set one header and
//! inherit a granted agent's memory scope.
//!
//! So Even now mints a real credential when it starts a run: 32 bytes from the
//! OS RNG, handed to that ONE child process as `EVEN_AGENT_TOKEN`, and known to
//! the app only through this registry. The bridge resolves the caller by looking
//! the token up here (`X-Even-Agent-Token`); the install id alone authenticates
//! nothing any more.
//!
//! Properties this file is responsible for:
//! - **Never on disk.** The registry is process-global memory, so it dies with
//!   the app and a token cannot outlive the process that minted it.
//! - **Digests, not tokens.** The map is keyed by the token's SHA-256, so the
//!   app's own memory never holds a replayable copy of a live token (the only
//!   plaintext copies are the `RunToken` guard and the child's environment).
//! - **Dies with its run.** `RunToken` revokes on drop, including on panic and
//!   on an early return, so an ended run's token stops authenticating.
//! - **Never logged.** `RunToken` has no `Debug`/`Serialize`/`Clone`, its value
//!   lives in `Zeroizing`, and lookups take the token but return only an install
//!   id, so no error path can echo one.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Entropy per token. 32 bytes is the same budget the secret broker uses for
/// handles; guessing one is not a threat model anyone needs to reason about.
const TOKEN_BYTES: usize = 32;

/// The environment variable an Even-launched run carries its token in.
pub const TOKEN_ENV: &str = "EVEN_AGENT_TOKEN";

/// The header the bundled MCP servers present it in.
pub const TOKEN_HEADER: &str = "X-Even-Agent-Token";

/// `sha256(token) -> install_id`. Process-global and memory-only, by design.
fn registry() -> &'static Mutex<HashMap<String, String>> {
    static REG: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

fn digest_of(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// The chat thread a run works in, by token digest (absent: the agent's
/// original thread, or not a chat). Lets what a run sets going report back to
/// the conversation that asked for it.
fn threads() -> &'static Mutex<HashMap<String, String>> {
    static T: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The thread of the run with this id (`run_for_token`'s second half).
pub fn thread_of_run(digest: &str) -> Option<String> {
    threads().lock().ok()?.get(digest).cloned()
}

/// A live run's credential. Hand `value()` to exactly one child process and keep
/// the guard alive for as long as that run may call the bridge: dropping it
/// revokes the token.
pub struct RunToken {
    value: Zeroizing<String>,
    digest: String,
    install_id: String,
}

impl RunToken {
    /// The token to put in the child's `EVEN_AGENT_TOKEN`. Never log this.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Note which of the agent's threads this run works in.
    pub fn set_thread(&self, thread: Option<&str>) {
        if let (Some(t), Ok(mut map)) = (thread, threads().lock()) {
            map.insert(self.digest.clone(), t.to_string());
        }
    }

    /// The install this token speaks for (not a secret).
    pub fn install_id(&self) -> &str {
        &self.install_id
    }
}

impl Drop for RunToken {
    fn drop(&mut self) {
        if let Ok(mut map) = registry().lock() {
            map.remove(&self.digest);
        }
        if let Ok(mut map) = threads().lock() {
            map.remove(&self.digest);
        }
        // "Allow for this run" ends with the run.
        crate::vault::forget_run(&self.digest);
    }
}

/// Mint a token that authenticates `install_id` until the returned guard drops.
///
/// Errors when the OS RNG fails. That must stay an error rather than a fallback:
/// `getrandom` failing and leaving the buffer zeroed would mint a *predictable*
/// token, which is worse than the self-asserted identity this replaces. The
/// caller runs the agent without a token instead, and its memory reads fail
/// closed at the bridge.
pub fn mint(install_id: &str) -> Result<RunToken, String> {
    let mut bytes = Zeroizing::new(vec![0u8; TOKEN_BYTES]);
    getrandom::getrandom(&mut bytes).map_err(|e| format!("OS random source unavailable: {e}"))?;
    let value = Zeroizing::new(hex::encode(&*bytes));
    let digest = digest_of(&value);
    registry()
        .lock()
        .map_err(|_| "run-token registry is poisoned".to_string())?
        .insert(digest.clone(), install_id.to_string());
    Ok(RunToken { value, digest, install_id: install_id.to_string() })
}

/// The install id a token authenticates, or `None` when no live run owns it:
/// it was never minted, or its run has ended. Callers must treat `None` as a
/// refusal, never as "unidentified".
pub fn install_for_token(token: &str) -> Option<String> {
    run_for_token(token).map(|(install, _)| install)
}

/// The same, with an id for the one run the token belongs to. The id is the
/// token's digest: it cannot be turned back into a credential.
pub fn run_for_token(token: &str) -> Option<(String, String)> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let digest = digest_of(token);
    let install = registry().lock().ok()?.get(&digest).cloned()?;
    Some((install, digest))
}

/// How many tokens are live. Diagnostics and tests only.
pub fn live_count() -> usize {
    registry().lock().map(|m| m.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minted_token_resolves_to_its_install_and_dies_with_the_run() {
        let t = mint("acme-1").unwrap();
        let token = t.value().to_string();
        assert_eq!(install_for_token(&token).as_deref(), Some("acme-1"));

        // Run ends → the token stops authenticating. Nothing else has to be
        // called: dropping the guard IS the revocation.
        drop(t);
        assert_eq!(install_for_token(&token), None);
    }

    #[test]
    fn a_run_knows_its_thread_until_it_ends() {
        let t = mint("ea").unwrap();
        let (_, run) = run_for_token(t.value()).unwrap();
        t.set_thread(None);
        assert_eq!(thread_of_run(&run), None, "the original thread has no name");
        t.set_thread(Some("t1"));
        assert_eq!(thread_of_run(&run).as_deref(), Some("t1"));
        drop(t);
        assert_eq!(thread_of_run(&run), None);
    }

    #[test]
    fn a_token_that_was_never_minted_resolves_to_nothing() {
        assert_eq!(install_for_token("deadbeef"), None);
        assert_eq!(install_for_token(""), None);
        assert_eq!(install_for_token("   "), None);
    }

    #[test]
    fn tokens_are_unique_and_long_enough_to_be_unguessable() {
        let a = mint("i").unwrap();
        let b = mint("i").unwrap();
        assert_ne!(a.value(), b.value());
        assert_eq!(a.value().len(), TOKEN_BYTES * 2, "32 bytes, hex");
        assert!(a.value().chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn the_registry_never_holds_the_token_itself() {
        let t = mint("acme-2").unwrap();
        let map = registry().lock().unwrap();
        assert!(
            !map.keys().any(|k| k == t.value()),
            "the registry must key on the digest, not the token"
        );
        assert!(map.values().any(|v| v == "acme-2"));
    }

    #[test]
    fn one_run_ending_does_not_revoke_another() {
        // Two concurrent runs of the SAME agent (a second chat turn while the
        // first is still streaming) hold independent credentials.
        let a = mint("same-install").unwrap();
        let b = mint("same-install").unwrap();
        let (ta, tb) = (a.value().to_string(), b.value().to_string());
        drop(a);
        assert_eq!(install_for_token(&ta), None);
        assert_eq!(install_for_token(&tb).as_deref(), Some("same-install"));
        drop(b);
        assert_eq!(install_for_token(&tb), None);
    }
}
