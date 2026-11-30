//! Built-in Even Agents — preinstalled on first launch, upgraded on later ones.
//!
//! On startup, the app compares the bundled `even/agent-creator` package
//! against the install records. A fresh setup (no records, no verified org
//! policy) gets it installed; an existing install is upgraded when the bundled
//! version is strictly newer (install_package supersedes the old record). A
//! Removed tombstone with no live install means the user deleted it, and it is
//! never resurrected. Envelopes are assembled from the embedded manifest/skill
//! and installed as unsigned local-dev packages (reason: "bundled built-in
//! agent").

use crate::even_agents::installer::{
    assemble_unsigned_envelope, install_package, list_install_records, InstallOptions,
    InstallRecord, InstallSource, InstallState,
};
use crate::even_agents::org::load_verified_policy;

const PACKAGE_ID: &str = "even/agent-creator";
const COMPONENT_ID: &str = "agent-creator";

const MANIFEST: &str =
    include_str!("../../../docs/even-control-plane/examples/even-agent-creator/manifest.json");
const SKILL: &str =
    include_str!("../../../docs/even-control-plane/examples/even-agent-creator/SKILL.md");

/// The version baked into the embedded manifest.
fn bundled_version() -> String {
    serde_json::from_str::<serde_json::Value>(MANIFEST)
        .ok()
        .and_then(|m| m["version"].as_str().map(str::to_string))
        .unwrap_or_default()
}

/// "1.2.3"-style version → comparable triple; non-numeric parts count as 0.
fn parse_semver(v: &str) -> (u64, u64, u64) {
    let mut it = v.trim().split('.').map(|part| {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u64>().unwrap_or(0)
    });
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

/// Pure decision: given the existing records, should the bundled version be
/// (re)installed?
///
/// - No record for the package → yes (fresh setup).
/// - A live install exists → only when the bundled version is strictly newer
///   than the newest live one (install_package supersedes the old record).
/// - No live install but a Removed tombstone → never: the user deleted it and
///   resurrecting it would be creepy. Reinstalling is an explicit user action.
/// - No live install and no tombstone (e.g. only a Failed record) → yes: a
///   crashed preinstall retries on the next start.
fn upgrade_decision(records: &[InstallRecord], bundled: &str) -> bool {
    let mine: Vec<&InstallRecord> =
        records.iter().filter(|r| r.package_id == PACKAGE_ID).collect();
    if mine.is_empty() {
        return true;
    }
    let newest_live = mine
        .iter()
        .filter(|r| {
            !matches!(
                r.state,
                InstallState::Removed | InstallState::Superseded | InstallState::Failed
            )
        })
        .max_by_key(|r| parse_semver(&r.version));
    match newest_live {
        Some(live) => parse_semver(bundled) > parse_semver(&live.version),
        None => !mine.iter().any(|r| r.state == InstallState::Removed),
    }
}

/// Should the bundled `even/agent-creator` be (re)installed?
///
/// Applies `upgrade_decision` over the install records, and always defers to a
/// verified org policy (a policy means the admin controls the catalog).
pub fn should_preinstall(now_unix: i64) -> bool {
    let records = list_install_records().unwrap_or_default();
    if !upgrade_decision(&records, &bundled_version()) {
        return false;
    }
    // Verified org policy → admin controls the catalog, skip.
    if let Ok(Some(_)) = load_verified_policy(now_unix) {
        return false;
    }
    true
}

/// Assemble and install the bundled agent-creator package.
///
/// Errors are logged (eprintln) but never panic. Safe to call on every startup
/// — a no-op until a newer bundled version ships, which then supersedes the
/// installed one.
pub fn preinstall_if_needed(now_unix: i64) {
    let result = (|| -> Result<(), String> {
        let components = vec![(COMPONENT_ID.to_string(), SKILL.as_bytes().to_vec())];
        let envelope = assemble_unsigned_envelope(MANIFEST, &components, now_unix)?;

        // Register the skill into every coding agent that's actually installed,
        // same as a hand-picked install from the dialog would.
        let opts = InstallOptions {
            agents: crate::agents::present_agent_ids(),
            enterprise_mode: false,
            allow_unsigned: true,
            unsigned_reason: Some("bundled built-in agent".into()),
            source: InstallSource::LocalPath,
            roots_extra: vec![],
            revocation: None,
            now_unix,
        };

        let installed = install_package(&envelope, &opts)?;

        // Mark the preinstalled record as built-in so the UI shows a neutral
        // "built-in" badge instead of the "unsigned" warning. Match by the
        // returned install_id: with upgrades there can be superseded records
        // for the same package.
        if let Ok(records) = list_install_records() {
            if let Some(mut rec) =
                records.into_iter().find(|r| r.install_id == installed.install_id)
            {
                rec.builtin = true;
                let _ = crate::even_agents::installer::write_install_record(&rec);
            }
        }

        Ok(())
    })();

    if let Err(e) = result {
        eprintln!("built-in agent preinstall failed: {e}");
    }
}

/// Spawn a background thread to preinstall bundled Even Agents.
///
/// Never panics. On failure the error is logged and a future restart retries.
pub fn ensure_builtin_agents() {
    std::thread::Builder::new()
        .name("even-builtin-agent".into())
        .spawn(move || {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if should_preinstall(now) {
                preinstall_if_needed(now);
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::even_agents::installer::InstallState;

    fn new_install_id() -> String {
        let mut b = [0u8; 16];
        getrandom::getrandom(&mut b).unwrap();
        hex::encode(b)
    }

    fn unsigned_envelope_for(package_id: &str, publisher_id: &str) -> String {
        let payload = serde_json::json!({
            "schema_version": "1",
            "canonicalization_version": "1",
            "package_id": package_id,
            "publisher_id": publisher_id,
            "version": "1.0.0",
            "compatibility": {},
            "components": [],
            "capabilities": {}
        });
        let pd = crate::even_agents::canonical::canonical_digest(&payload.to_string()).unwrap();
        serde_json::json!({
            "envelope_schema_version": "1",
            "package_format": "even_agent_package",
            "payload": payload,
            "signed": {
                "statement_version": "1",
                "domain": "even-agent-envelope-v1",
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": package_id,
                "publisher_id": publisher_id,
                "version": "1.0.0",
                "payload_digest": pd,
                "component_digests": [],
                "issued_at": "2026-06-28T12:00:00Z"
            },
            "signatures": []
        })
        .to_string()
    }

    fn dev_opts(now: i64) -> InstallOptions {
        InstallOptions {
            agents: vec![],
            enterprise_mode: false,
            allow_unsigned: true,
            unsigned_reason: Some("test".into()),
            source: InstallSource::LocalPath,
            roots_extra: vec![],
            revocation: None,
            now_unix: now,
        }
    }

    /// Creates a temporary HOME, runs the closure, then restores HOME and cleans up.
    fn with_temp_home(f: impl FnOnce(i64)) {
        let _env = crate::test_env_lock();
        let tmp =
            std::env::temp_dir().join(format!("even-builtin-{}", new_install_id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let prev_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", &tmp);
        let now = 1_780_000_000i64;

        f(now);

        match prev_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn preinstall_decides_true_on_fresh_system() {
        with_temp_home(|now| {
            assert!(should_preinstall(now));
        });
    }

    #[test]
    fn preinstall_decides_false_when_already_installed() {
        with_temp_home(|now| {
            assert!(should_preinstall(now));
            preinstall_if_needed(now);
            // After install, should_preinstall returns false.
            assert!(!should_preinstall(now));
        });
    }

    #[test]
    fn preinstall_e2e_temp_home() {
        with_temp_home(|now| {
            preinstall_if_needed(now);

            let records = list_install_records().expect("list records");
            let agent = records.iter().find(|r| r.package_id == PACKAGE_ID);
            assert!(agent.is_some(), "expected an install record for {PACKAGE_ID}");
            let rec = agent.unwrap();
            assert_eq!(rec.state, InstallState::Active);
            assert!(rec.unsigned_local_dev);
            assert!(rec.builtin, "preinstalled record must have builtin == true");
            // Should have at least one component record
            assert!(!rec.components.is_empty(), "expected at least one component");
        });
    }

    #[test]
    fn preinstall_never_resurrects_a_removed_install() {
        with_temp_home(|now| {
            preinstall_if_needed(now);
            crate::even_agents::installer::remove_package(
                Some(PACKAGE_ID.to_string()),
                None,
                now + 10,
            )
            .expect("remove");
            assert!(
                !should_preinstall(now + 20),
                "a Removed tombstone must block preinstall — the user deleted it"
            );
        });
    }

    fn rec(version: &str, state: InstallState) -> InstallRecord {
        serde_json::from_value(serde_json::json!({
            "install_id": format!("i-{version}-{:?}", state),
            "package_id": PACKAGE_ID,
            "version": version,
            "payload_digest": "sha256:x",
            "package_key": "k",
            "version_key": "vk",
            "state": serde_json::to_value(&state).unwrap(),
            "installed_at": "2026-01-01T00:00:00Z",
        }))
        .expect("test record")
    }

    #[test]
    fn upgrade_decision_covers_the_lifecycle() {
        // Fresh setup: install.
        assert!(upgrade_decision(&[], "1.0.0"));
        // Equal or newer live install: leave it alone.
        assert!(!upgrade_decision(&[rec("1.3.0", InstallState::Active)], "1.3.0"));
        assert!(!upgrade_decision(&[rec("2.0.0", InstallState::Active)], "1.3.0"));
        // Older live install: upgrade.
        assert!(upgrade_decision(&[rec("1.0.0", InstallState::Active)], "1.3.0"));
        // Removed tombstone with no live install: never resurrect.
        assert!(!upgrade_decision(&[rec("1.0.0", InstallState::Removed)], "1.3.0"));
        // Tombstone from an old removal plus a live older install: still upgrade.
        assert!(upgrade_decision(
            &[rec("0.9.0", InstallState::Removed), rec("1.0.0", InstallState::Active)],
            "1.3.0"
        ));
        // Only a Failed record: a crashed preinstall retries.
        assert!(upgrade_decision(&[rec("1.3.0", InstallState::Failed)], "1.3.0"));
        // Superseded history is ignored; only the live version matters.
        assert!(upgrade_decision(
            &[rec("1.0.0", InstallState::Superseded), rec("1.2.0", InstallState::Active)],
            "1.3.0"
        ));
        assert!(!upgrade_decision(
            &[rec("1.0.0", InstallState::Superseded), rec("1.2.0", InstallState::Active)],
            "1.2.0"
        ));
    }

    #[test]
    fn bundled_version_parses_from_the_embedded_manifest() {
        let v = bundled_version();
        assert!(
            parse_semver(&v) > (0, 0, 0),
            "embedded manifest must carry a parseable version, got {v:?}"
        );
    }

    #[test]
    fn preinstall_is_idempotent() {
        with_temp_home(|now| {
            // First call installs.
            preinstall_if_needed(now);
            let count = list_install_records()
                .unwrap()
                .iter()
                .filter(|r| r.package_id == PACKAGE_ID)
                .count();
            assert_eq!(count, 1);

            // Second call should be a no-op (should_preinstall returns false).
            preinstall_if_needed(now);
            let count = list_install_records()
                .unwrap()
                .iter()
                .filter(|r| r.package_id == PACKAGE_ID)
                .count();
            assert_eq!(count, 1, "second call should not create another install record");
        });
    }
}
