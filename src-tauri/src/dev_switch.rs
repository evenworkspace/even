//! Test switches read from the environment. They work in debug builds only: a
//! local program can set a variable for the whole login session, and these
//! change where keys are kept or skip a prompt.

use std::ffi::OsString;

/// The value of a test switch, or None in a release build.
pub fn get(name: &str) -> Option<OsString> {
    read(cfg!(debug_assertions), name)
}

/// Is a test switch set to "1"?
pub fn on(name: &str) -> bool {
    get(name).is_some_and(|v| v == "1")
}

fn read(debug: bool, name: &str) -> Option<OsString> {
    debug.then(|| std::env::var_os(name)).flatten().filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_build_ignores_every_switch() {
        // PATH is set everywhere, so this needs no change to the environment.
        assert!(read(true, "PATH").is_some());
        assert!(read(false, "PATH").is_none());
    }

    /// Finding 14: the switches that move or expose a key are read only here.
    #[test]
    fn key_switches_are_never_read_directly() {
        fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let mut files = vec![];
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        assert!(files.len() > 50);
        for f in files {
            let src = std::fs::read_to_string(&f).unwrap();
            for name in ["EVEN_VAULT_", "EVEN_MEMORY_NO_KEYCHAIN", "EVEN_PASSKEY_TEST"] {
                for call in ["var(\"", "var_os(\""] {
                    assert!(!src.contains(&format!("env::{call}{name}")), "{}: read {name} through dev_switch", f.display());
                }
            }
        }
    }
}
