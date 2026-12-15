// Native menu so keyboard accelerators fire even when a child webview (the
// browser or an app) holds focus. macOS checks menu key-equivalents before the
// key reaches the focused view — something a DOM listener can't do. Each custom
// item's id is a frontend shortcut id; on activation we emit "even://menu" with
// that id and the frontend routes it through the same shortcut bus as its DOM
// listener. A full Edit menu is included because a custom menu replaces the
// macOS default (without it, Copy/Paste/Undo would stop working in inputs).
//
// The keys are the user's: the frontend (src/lib/shortcuts.ts) sends every
// command that has one, and a command without a place in the menus below goes
// to "More Shortcuts", since a key only works as a menu item's. What is written
// here are the defaults, in use until the frontend has started.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use tauri::menu::{
    AboutMetadata, Menu, MenuBuilder, MenuItem, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder,
};
use tauri::{AppHandle, Emitter, Runtime};

/// A command and its key, as the frontend sends them.
#[derive(serde::Deserialize, Clone, Debug)]
pub struct MenuKey {
    id: String,
    label: String,
    accel: String,
}

/// What the menu is built from.
#[derive(Default, Clone)]
pub struct Model {
    layouts: Vec<String>,
    /// None until the frontend has sent the user's keys.
    keys: Option<Vec<MenuKey>>,
    /// The user is choosing a key: none of them act, so the press reaches the
    /// page that asks for it.
    paused: bool,
}

static MODEL: Mutex<Option<Model>> = Mutex::new(None);

fn model() -> MutexGuard<'static, Option<Model>> {
    MODEL.lock().unwrap_or_else(|e| e.into_inner())
}

/// The keys in use while one menu is built, and which commands got a place.
struct Keys<'a> {
    paused: bool,
    set: Option<HashMap<&'a str, &'a str>>,
    placed: HashSet<String>,
}

impl<'a> Keys<'a> {
    fn new(m: &'a Model) -> Self {
        let set = m.keys.as_ref().map(|ks| ks.iter().map(|k| (k.id.as_str(), k.accel.as_str())).collect());
        Keys { paused: m.paused, set, placed: HashSet::new() }
    }

    /// The key of a command; `default` until the user's are known.
    fn of(&mut self, id: &str, default: &str) -> Option<String> {
        self.placed.insert(id.to_string());
        if self.paused {
            return None;
        }
        let key = match &self.set {
            Some(set) => set.get(id).copied().unwrap_or(""),
            None => default,
        };
        (!key.is_empty()).then(|| key.to_string())
    }
}

/// Metadata for the native "About Even" item. macOS shows its standard About
/// panel either way, but on Windows/Linux the predefined About item is a no-op
/// unless metadata is supplied — without this, clicking "About Even" did nothing.
fn about_metadata() -> AboutMetadata<'static> {
    AboutMetadata {
        name: Some("Even".into()),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        website: Some("https://even.dev".into()),
        ..Default::default()
    }
}

fn item<R: Runtime>(app: &AppHandle<R>, id: &str, label: &str, accel: Option<String>) -> tauri::Result<MenuItem<R>> {
    let b = MenuItemBuilder::with_id(id, label);
    match accel {
        // One the system cannot use leaves the item without a key.
        Some(a) => b.accelerator(a),
        None => b,
    }
    .build(app)
}

pub fn build<R: Runtime>(app: &AppHandle<R>, model: &Model) -> tauri::Result<Menu<R>> {
    let mut keys = Keys::new(model);
    let mut mi = |id: &str, label: &str, default: &str| item(app, id, label, keys.of(id, default));

    let app_menu = SubmenuBuilder::new(app, "Even")
        .item(&PredefinedMenuItem::about(app, Some("About Even"), Some(about_metadata()))?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("check-updates", "Check for Updates…", "")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("show-settings", "Settings…", "CmdOrCtrl+,")?)
        .item(&mi("show-vault", "Vault…", "CmdOrCtrl+Alt+V")?)
        .item(&mi("show-coding-agents", "Coding Agents…", "CmdOrCtrl+Alt+A")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&PredefinedMenuItem::hide(app, None)?)
        .item(&PredefinedMenuItem::hide_others(app, None)?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&PredefinedMenuItem::quit(app, None)?)
        .build()?;

    let edit = SubmenuBuilder::new(app, "Edit")
        .item(&PredefinedMenuItem::undo(app, None)?)
        .item(&PredefinedMenuItem::redo(app, None)?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&PredefinedMenuItem::cut(app, None)?)
        .item(&PredefinedMenuItem::copy(app, None)?)
        .item(&PredefinedMenuItem::paste(app, None)?)
        .item(&PredefinedMenuItem::select_all(app, None)?)
        .build()?;

    let view = SubmenuBuilder::new(app, "View")
        .item(&mi("command-palette", "Command Palette…", "CmdOrCtrl+Shift+P")?)
        .item(&mi("toggle-assistant", "Switch Assistant / Workspace", "CmdOrCtrl+Shift+J")?)
        .item(&mi("detach-assistant", "Assistant in Its Own Window", "")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("toggle-left", "Toggle Left Sidebar", "CmdOrCtrl+B")?)
        .item(&mi("toggle-terminal", "Toggle Terminal", "CmdOrCtrl+J")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("open-code", "Toggle Code", "CmdOrCtrl+Alt+1")?)
        .item(&mi("open-browser", "Toggle Browser", "CmdOrCtrl+Alt+2")?)
        .item(&mi("open-agent", "Toggle Even agents", "CmdOrCtrl+Alt+3")?)
        .item(&mi("open-memory", "Toggle Memory", "CmdOrCtrl+Alt+4")?)
        .item(&mi("open-computer", "Toggle Computers", "CmdOrCtrl+Alt+5")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("zoom-in", "Zoom In", "CmdOrCtrl+=")?)
        .item(&mi("zoom-out", "Zoom Out", "CmdOrCtrl+-")?)
        .item(&mi("zoom-reset", "Reset Zoom", "CmdOrCtrl+0")?)
        .build()?;

    let assistant = SubmenuBuilder::new(app, "Assistant")
        .item(&mi("ea-focus", "Go to the Message Box", "CmdOrCtrl+Alt+I")?)
        .item(&mi("ea-new-chat", "New Chat", if cfg!(target_os = "macos") { "CmdOrCtrl+N" } else { "CmdOrCtrl+Shift+N" })?)
        .item(&mi("ea-next-chat", "Next Chat", "CmdOrCtrl+Alt+Down")?)
        .item(&mi("ea-prev-chat", "Previous Chat", "CmdOrCtrl+Alt+Up")?)
        .item(&mi("ea-stop", "Stop the Reply", "CmdOrCtrl+.")?)
        .item(&mi("ea-attach", "Attach Files…", "CmdOrCtrl+Alt+U")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("ea-model", "Choose Agent and Model…", "CmdOrCtrl+Alt+M")?)
        .item(&mi("ea-next-model", "Next Model", "CmdOrCtrl+Alt+]")?)
        .item(&mi("ea-prev-model", "Previous Model", "CmdOrCtrl+Alt+[")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("ea-stage", "Open / Close the Stage", "CmdOrCtrl+Alt+S")?)
        .item(&mi("ea-sidebar", "Open / Close the Side Bar", "CmdOrCtrl+Alt+B")?)
        .item(&mi("ea-chats", "Chats", "CmdOrCtrl+Alt+6")?)
        .item(&mi("ea-routines", "Routines", "CmdOrCtrl+Alt+7")?)
        .item(&mi("ea-missions", "Missions", "CmdOrCtrl+Alt+8")?)
        .item(&mi("ea-companies", "Companies", "CmdOrCtrl+Alt+9")?)
        .item(&mi("ea-memory", "Memory", "CmdOrCtrl+Alt+0")?)
        .build()?;

    let pane = SubmenuBuilder::new(app, "Pane")
        .item(&mi("split-lr", "Split Left / Right", "CmdOrCtrl+D")?)
        .item(&mi("split-tb", "Split Top / Bottom", "CmdOrCtrl+Shift+D")?)
        .item(&mi("split-worktree", "Split into New Worktree", "CmdOrCtrl+Alt+D")?)
        .item(&mi("pane-new-tab", "New Terminal Tab", "CmdOrCtrl+Shift+T")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("pane-next", "Next Pane", "CmdOrCtrl+Alt+Right")?)
        .item(&mi("pane-prev", "Previous Pane", "CmdOrCtrl+Alt+Left")?)
        .item(&mi("collapse-pane", "Collapse / Expand Pane", "CmdOrCtrl+E")?)
        .item(&mi("close-pane", "Close Pane", "CmdOrCtrl+Shift+W")?)
        .build()?;

    let browser = SubmenuBuilder::new(app, "Browser")
        .item(&mi("browser-address", "Go to the Address Bar", if cfg!(target_os = "macos") { "CmdOrCtrl+L" } else { "F6" })?)
        .item(&mi("browser-new-tab", "New Tab", "CmdOrCtrl+T")?)
        .item(&mi("browser-close-tab", "Close Tab", "CmdOrCtrl+W")?)
        .item(&mi("browser-next-tab", "Next Tab", "CmdOrCtrl+Shift+]")?)
        .item(&mi("browser-prev-tab", "Previous Tab", "CmdOrCtrl+Shift+[")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("browser-back", "Back", "CmdOrCtrl+[")?)
        .item(&mi("browser-forward", "Forward", "CmdOrCtrl+]")?)
        .item(&mi("browser-reload", "Reload Page", "CmdOrCtrl+R")?)
        .item(&mi("browser-hard-reload", "Hard Reload Page", "CmdOrCtrl+Shift+R")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi("browser-bookmark", "Bookmark This Page", "CmdOrCtrl+Shift+B")?)
        .item(&mi("browser-history", "History", "CmdOrCtrl+Alt+Y")?)
        .item(&mi("browser-split", "Second Browser", "CmdOrCtrl+Alt+\\")?)
        .item(&mi("browser-fullscreen", "Toggle Browser Fullscreen", "CmdOrCtrl+Shift+F")?)
        .build()?;

    let apps = SubmenuBuilder::new(app, "Apps")
        .item(&mi("add-app", "Add App", "CmdOrCtrl+Shift+A")?)
        .build()?;

    let agents = SubmenuBuilder::new(app, "Agents")
        .item(&mi("launch-agent", "Start a Coding Agent…", "CmdOrCtrl+Alt+G")?)
        .item(&mi("add-mcp", "Add MCP Server", "CmdOrCtrl+Shift+M")?)
        .item(&mi("add-skill", "Add Skill", "CmdOrCtrl+Shift+K")?)
        .build()?;

    // The saved layouts live in the frontend, which sends their names when they
    // change. None: a disabled "No saved layouts"; otherwise one "Switch to
    // <name>" per layout, the first nine with a key.
    let mut lb = SubmenuBuilder::new(app, "Layouts")
        .item(&mi("layout-save", "Save Current Layout", "CmdOrCtrl+S")?)
        .item(&PredefinedMenuItem::separator(app)?);
    if model.layouts.is_empty() {
        let none = MenuItemBuilder::with_id("layout-none", "No saved layouts")
            .enabled(false)
            .build(app)?;
        lb = lb.item(&none);
    } else {
        for (i, name) in model.layouts.iter().enumerate() {
            let default = if i < 9 { format!("CmdOrCtrl+{}", i + 1) } else { String::new() };
            lb = lb.item(&mi(&format!("layout-{}", i + 1), &format!("Switch to {name}"), &default)?);
        }
    }
    let layouts = lb.build()?;

    let window = SubmenuBuilder::new(app, "Window")
        .item(&PredefinedMenuItem::minimize(app, None)?)
        .item(&PredefinedMenuItem::fullscreen(app, None)?)
        .build()?;

    let mut help =
        SubmenuBuilder::new(app, "Help").item(&mi("shortcuts-help", "Keyboard Shortcuts", "CmdOrCtrl+/")?);
    let rest = more(model, &keys.placed);
    if !rest.is_empty() {
        let mut sub = SubmenuBuilder::new(app, "More Shortcuts");
        for k in rest {
            sub = sub.item(&item(app, &k.id, &k.label, keys.of(&k.id, ""))?);
        }
        help = help.item(&sub.build()?);
    }
    let help = help.build()?;

    MenuBuilder::new(app)
        .items(&[&app_menu, &edit, &view, &assistant, &pane, &browser, &apps, &agents, &layouts, &window, &help])
        .build()
}

/// Forward a menu activation to the frontend, which routes it through the same
/// shortcut bus as the DOM listener. Predefined items (copy/quit/...) are handled
/// natively; emitting their ids is harmless (no frontend handler matches).
pub fn on_event<R: Runtime>(app: &AppHandle<R>, id: &str) {
    // The assistant has a window of its own and it is in front: its shortcuts
    // act there, not on the panes and tabs of the window behind it.
    let event = if crate::assistant_window::focused(app) { "even://assistant-menu" } else { "even://menu" };
    let _ = app.emit(event, id);
}

/// Commands with a key and no place in the menus. A layout that was never saved
/// has nothing to switch to.
fn more<'a>(model: &'a Model, placed: &HashSet<String>) -> Vec<&'a MenuKey> {
    let keys = model.keys.iter().flatten();
    keys.filter(|k| !placed.contains(&k.id) && !k.id.starts_with("layout-")).collect()
}

/// Change the model and show the menu it makes.
fn update(app: &AppHandle, change: impl FnOnce(&mut Model)) -> Result<(), String> {
    let next = {
        let mut m = model();
        let m = m.get_or_insert_with(Model::default);
        change(m);
        m.clone()
    };
    // Linux has no menu: its shortcuts are the page's (src/lib/shortcuts.ts),
    // and a menu's keys would take them first.
    if cfg!(target_os = "linux") {
        return Ok(());
    }
    let menu = build(app, &next).map_err(|e| e.to_string())?;
    app.set_menu(menu).map_err(|e| e.to_string())?;
    Ok(())
}

/// The saved layouts' names, whenever they change.
#[tauri::command]
pub fn menu_set_layouts(app: AppHandle, names: Vec<String>) -> Result<(), String> {
    update(&app, |m| m.layouts = names)
}

/// Every command that has a key, whenever the user changes one.
#[tauri::command]
pub fn menu_set_shortcuts(app: AppHandle, keys: Vec<MenuKey>) -> Result<(), String> {
    update(&app, |m| m.keys = Some(keys))
}

/// No key acts while the user chooses one.
#[tauri::command]
pub fn menu_pause_shortcuts(app: AppHandle, paused: bool) -> Result<(), String> {
    update(&app, |m| m.paused = paused)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &str, accel: &str) -> MenuKey {
        MenuKey { id: id.into(), label: id.into(), accel: accel.into() }
    }

    #[test]
    fn the_users_keys_replace_the_defaults() {
        let mut m = Model::default();
        assert_eq!(Keys::new(&m).of("show-vault", "CmdOrCtrl+Alt+V").as_deref(), Some("CmdOrCtrl+Alt+V"));
        m.keys = Some(vec![key("show-vault", "F9")]);
        let mut keys = Keys::new(&m);
        assert_eq!(keys.of("show-vault", "CmdOrCtrl+Alt+V").as_deref(), Some("F9"));
        // The user took its key away: the default must not come back.
        assert_eq!(keys.of("toggle-left", "CmdOrCtrl+B"), None);
        m.paused = true;
        assert_eq!(Keys::new(&m).of("show-vault", "CmdOrCtrl+Alt+V"), None);
    }

    #[test]
    fn a_key_without_a_place_still_gets_an_item() {
        let m = Model {
            keys: Some(vec![key("show-vault", "F9"), key("model:claude:opus", "F8"), key("layout-4", "CmdOrCtrl+4")]),
            ..Model::default()
        };
        let mut keys = Keys::new(&m);
        keys.of("show-vault", "");
        let ids: Vec<_> = more(&m, &keys.placed).iter().map(|k| k.id.as_str()).collect();
        assert_eq!(ids, ["model:claude:opus"]);
    }
}
