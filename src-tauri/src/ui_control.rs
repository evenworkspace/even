//! Agents driving Even's own interface: `/ui/click`, `/ui/type`, `/ui/key`,
//! `/ui/snapshot`, and Even's commands by name (`/ui/commands`, `/ui/command`).
//!
//! Parts marked `data-even-private` (the Vault, approvals, pairing, and what
//! speaks as the user to their assistant) are closed to agents, and no answer may say anything about them. Two rules make that
//! hold:
//!
//! - A selector may only NAME an element. Anything that can ask a question
//!   (`input[value^="4"]`, `:has(...)`, `:valid`) is refused before it reaches
//!   the page, because "did it match?" would be an answer about a field.
//! - A private element is passed over as if it were not there, so "private" and
//!   "no such element" are the same reply, and no reply quotes the page.

use std::sync::OnceLock;

use serde_json::{json, Value};
use tauri::AppHandle;

/// Every attribute a selector may name, always as `[name="exact value"]`. They
/// are set by Even's own code, never from what a user types.
const ATTRS: &str = "data-even-ui|data-testid|type|name|id|role|aria-label";

const BAD_SELECTOR: &str = "use a selector from even_ui_snapshot, or a simple one: #id, .class, button, [data-even-ui=\"name\"], \
                            button:nth-of-type(2), joined by spaces or >. Others are refused";

/// Does `sel` only name an element? Tags, `#id`, `.class`, an exact value of
/// one of [`ATTRS`], and `:nth-of-type(n)`, joined by spaces or `>`.
/// `even_ui_snapshot` hands out nothing else.
pub(crate) fn plain(sel: &str) -> bool {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        // A name as CSS.escape writes it: React's ids hold colons.
        let name = r"(?:[A-Za-z0-9_-]|[^\x00-\x7F]|\\[0-9A-Fa-f]{1,6} ?|\\[^0-9A-Fa-f\r\n])+";
        let text = r#"(?:"(?:[^"\\\r\n]|\\["\\])*"|'[^'\\\r\n]*'|[A-Za-z0-9_-]+)"#;
        let more = format!(r"(?:[#.]{name}|\[(?:{ATTRS})={text}\]|:nth-of-type\([0-9]{{1,4}}\))");
        let part = format!(r"(?:[A-Za-z][A-Za-z0-9-]*{more}*|{more}+)");
        regex::Regex::new(&format!(r"^{part}(?:(?: *> *| +){part})*$")).unwrap()
    });
    sel.len() <= 800 && re.is_match(sel.trim())
}

fn selector(v: &Value) -> Result<String, String> {
    let s = v["selector"].as_str().ok_or("missing 'selector'")?;
    if !plain(s) {
        return Err(BAD_SELECTOR.into());
    }
    Ok(s.trim().to_string())
}

/// What runs in the page: one function of (what, arguments). The arguments go in
/// as JSON, so nothing an agent wrote is ever part of the script.
const PAGE_JS: &str = include_str!("ui_control.js");

/// Keys an agent may press. None with a modifier: those are commands, and
/// `/ui/command` knows which of them are the user's alone.
const KEYS: [&str; 11] =
    ["Enter", "Escape", " ", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown"];

fn page_js(op: &str, args: &Value) -> String {
    format!("(\n{}\n)({}, {args})", PAGE_JS.trim_end(), json!(op))
}

/// One `/ui/*` request, against the webview `label` ("main" for Even itself).
pub(crate) fn route(app: &AppHandle, label: &str, path: &str, body: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let flag = |k: &str| v[k] == json!(true);
    let (op, args) = match path {
        "/ui/click" => ("click", json!({ "selector": selector(&v)?, "right": flag("right"), "double": flag("double") })),
        "/ui/type" => {
            let text = v["text"].as_str().ok_or("missing 'text'")?;
            ("type", json!({ "selector": selector(&v)?, "text": text, "submit": flag("submit") }))
        }
        "/ui/key" => {
            let key = v["key"].as_str().map(|k| if k == "Space" { " " } else { k }).filter(|k| KEYS.contains(k));
            let on = if v["selector"].is_null() { None } else { Some(selector(&v)?) };
            ("key", json!({ "key": key.ok_or("press one of: Enter, Escape, Space, the arrows, Home, End, PageUp, PageDown")?, "selector": on }))
        }
        "/ui/snapshot" => ("snapshot", json!({})),
        "/ui/commands" => ("commands", json!({ "query": v["query"].as_str().unwrap_or("") })),
        "/ui/command" => ("command", json!({ "id": v["id"].as_str().ok_or("missing 'id'")? })),
        _ => return Err(format!("unknown route {path}")),
    };
    let js = page_js(op, &args);
    let mut out = crate::bridge::eval_json(app, label, &js)?;
    // The first time, the window looks up the user's own commands.
    for _ in 0..20 {
        if out != json!("loading") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
        out = crate::bridge::eval_json(app, label, &js)?;
    }
    if out.is_null() && op.starts_with("command") {
        return Err("Even's window is still opening. Try again in a moment".into());
    }
    if out.get("__evenError").is_some() {
        // The page's own words could quote a field.
        return Err("Even's interface did not take that".into());
    }
    Ok(json!({ "ok": true, "result": out }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selector_can_name_but_not_ask() {
        for ok in [
            "[data-even-ui=\"connect-key-input\"]", "[data-even-ui='connect-key-submit']", "[data-even-ui=\"agent-even/pr-review@1\"]",
            "[data-even-ui=\"a \\\" b\"]", "#radix-\\:r1\\:", "#\\31 23", "#«r1»", "button", "button:nth-of-type(12)", ".btn-primary",
            "dialog form > button[type=submit]", "nav button[aria-label=\"Close tab\"]", " #a ",
        ] {
            assert!(plain(ok), "{ok}");
        }
        for bad in [
            "input[inputmode=numeric][value^=\"4\"]", "[value=\"4242\"]", "input[value]", "html:has([data-even-private] input[value^=\"4242\"])",
            "input:valid", "input:not([value^='4'])", ":is(input)", "input:placeholder-shown", "button:nth-child(2)", "button:nth-of-type(2n)",
            "a, b", "a + b", "a ~ b", "*", "", "[data-even-ui^=a]", "[data-even-ui]", "[style='x']", "[title=\"a\"]", "#a\\\n b",
            "[name=\"a\" i]", "[name=\"a\"][value=\"4\"]", "button/**/", "[data-even-ui=\"a\\\n\"]",
        ] {
            assert!(!plain(bad), "{bad}");
        }
    }

    #[test]
    fn what_an_agent_wrote_is_only_ever_data() {
        let js = page_js("type", &json!({ "selector": "#a", "text": "\"}); alert(1) //" }));
        assert!(js.ends_with(r##")("type", {"selector":"#a","text":"\"}); alert(1) //"})"##), "{js}");
        assert!(!PAGE_JS.contains("el.value") && !PAGE_JS.contains("blocked"));
    }

    /// The routes that reach Even's own window go through this file.
    #[test]
    fn nothing_else_runs_agent_text_in_evens_window() {
        let bridge = include_str!("bridge.rs");
        assert!(!bridge.contains("eval_json(app, \"main\""));
        assert!(bridge.contains("crate::ui_control::route(app, \"main\", path, body)"));
    }

    /// The tab that is captured for an agent is the one that was checked, and
    /// it is checked again after the picture was taken.
    #[test]
    fn a_picture_is_of_the_tab_that_was_checked() {
        let bridge = include_str!("bridge.rs");
        let shot = &bridge[bridge.find("fn agent_screenshot(").unwrap()..];
        let shot = &shot[..shot.find("\n}\n").unwrap()];
        let guard = "crate::vault::screenshot_guard(app, label)?;";
        let at = shot.find("snapshot_label(app, label)").unwrap();
        assert!(shot.find(guard).unwrap() < at && shot.rfind(guard).unwrap() > at && !shot.contains("active_label"));
        let route = &bridge[bridge.find("if path == \"/screenshot\"").unwrap()..];
        let route = &route[..route.find("Ok(png)").unwrap()];
        assert!(route.contains("agent_screenshot(app, &l)") && !route.contains("snapshot_label("));
        assert_eq!(route.matches("active_label(app)").count(), 1, "the label is looked up once");
    }
}
