//! Fills real pages in a real web view. See src/vault/e2e.rs.
//! It has its own main: a web view needs the main thread.

fn main() {
    app_lib::vault_e2e(tauri::test::mock_context(tauri::test::noop_assets()))
}
