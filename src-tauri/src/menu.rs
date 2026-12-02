// Native menu so keyboard accelerators fire even when a child webview (the
// browser or an app) holds focus. macOS checks menu key-equivalents before the
// key reaches the focused view — something a DOM listener can't do. Each custom
// item's id is a frontend shortcut id; on activation we emit "even://menu" with
// that id and the frontend routes it through the same shortcut bus as its DOM
// listener. A full Edit menu is included because a custom menu replaces the
// macOS default (without it, Copy/Paste/Undo would stop working in inputs).

use tauri::menu::{
    AboutMetadata, Menu, MenuBuilder, MenuItem, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder,
};
use tauri::{AppHandle, Emitter, Runtime};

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

fn mi<R: Runtime>(app: &AppHandle<R>, id: &str, label: &str, accel: &str) -> tauri::Result<MenuItem<R>> {
    MenuItemBuilder::with_id(id, label).accelerator(accel).build(app)
}

pub fn build<R: Runtime>(app: &AppHandle<R>, layouts: &[String]) -> tauri::Result<Menu<R>> {
    let app_menu = SubmenuBuilder::new(app, "Even")
        .item(&PredefinedMenuItem::about(app, Some("About Even"), Some(about_metadata()))?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&MenuItemBuilder::with_id("check-updates", "Check for Updates…").build(app)?)
        .item(&MenuItemBuilder::with_id("mission-control", "Mission Control…").build(app)?)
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
        .item(&mi(app, "command-palette", "Command Palette…", "CmdOrCtrl+Shift+P")?)
        .item(&mi(app, "toggle-assistant", "Switch Assistant / Workspace", "CmdOrCtrl+Shift+J")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi(app, "toggle-left", "Toggle Left Sidebar", "CmdOrCtrl+B")?)
        .item(&mi(app, "toggle-terminal", "Toggle Terminal", "CmdOrCtrl+J")?)
        .item(&mi(app, "toggle-right", "Toggle Right Panel", "CmdOrCtrl+Alt+B")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi(app, "open-code", "Show Code", "CmdOrCtrl+Alt+1")?)
        .item(&mi(app, "open-browser", "Show Browser", "CmdOrCtrl+Alt+2")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi(app, "zoom-in", "Zoom In", "CmdOrCtrl+=")?)
        .item(&mi(app, "zoom-out", "Zoom Out", "CmdOrCtrl+-")?)
        .item(&mi(app, "zoom-reset", "Reset Zoom", "CmdOrCtrl+0")?)
        .build()?;

    let pane = SubmenuBuilder::new(app, "Pane")
        .item(&mi(app, "split-lr", "Split Left / Right", "CmdOrCtrl+D")?)
        .item(&mi(app, "split-tb", "Split Top / Bottom", "CmdOrCtrl+Shift+D")?)
        .item(&mi(app, "split-worktree", "Split into New Worktree", "CmdOrCtrl+Alt+D")?)
        .item(&mi(app, "close-pane", "Close Pane", "CmdOrCtrl+Shift+W")?)
        .build()?;

    let browser = SubmenuBuilder::new(app, "Browser")
        .item(&mi(app, "browser-new-tab", "New Tab", "CmdOrCtrl+T")?)
        .item(&mi(app, "browser-close-tab", "Close Tab", "CmdOrCtrl+W")?)
        .item(&mi(app, "browser-next-tab", "Next Tab", "CmdOrCtrl+Shift+]")?)
        .item(&mi(app, "browser-prev-tab", "Previous Tab", "CmdOrCtrl+Shift+[")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi(app, "browser-back", "Back", "CmdOrCtrl+[")?)
        .item(&mi(app, "browser-forward", "Forward", "CmdOrCtrl+]")?)
        .item(&mi(app, "browser-reload", "Reload Page", "CmdOrCtrl+R")?)
        .item(&mi(app, "browser-hard-reload", "Hard Reload Page", "CmdOrCtrl+Shift+R")?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&mi(app, "browser-fullscreen", "Toggle Browser Fullscreen", "CmdOrCtrl+Shift+F")?)
        .build()?;

    let apps = SubmenuBuilder::new(app, "Apps")
        .item(&mi(app, "add-app", "Add App", "CmdOrCtrl+Shift+A")?)
        .build()?;

    let agents = SubmenuBuilder::new(app, "Agents")
        .item(&mi(app, "add-mcp", "Add MCP Server", "CmdOrCtrl+Shift+M")?)
        .item(&mi(app, "add-skill", "Add Skill", "CmdOrCtrl+Shift+K")?)
        .build()?;

    // The saved layouts are dynamic (they live in the frontend). The list is
    // pushed via `menu_set_layouts`, which rebuilds + re-sets the whole menu. Empty
    // → a disabled "No saved layouts"; otherwise one "Switch to <name>" per layout,
    // the first nine getting Cmd+1..9.
    let mut lb = SubmenuBuilder::new(app, "Layouts")
        .item(&mi(app, "layout-save", "Save Current Layout", "CmdOrCtrl+S")?)
        .item(&PredefinedMenuItem::separator(app)?);
    if layouts.is_empty() {
        let none = MenuItemBuilder::with_id("layout-none", "No saved layouts")
            .enabled(false)
            .build(app)?;
        lb = lb.item(&none);
    } else {
        for (i, name) in layouts.iter().enumerate() {
            let id = format!("layout-{}", i + 1);
            let label = format!("Switch to {name}");
            let item = if i < 9 {
                MenuItemBuilder::with_id(&id, &label)
                    .accelerator(format!("CmdOrCtrl+{}", i + 1))
                    .build(app)?
            } else {
                MenuItemBuilder::with_id(&id, &label).build(app)?
            };
            lb = lb.item(&item);
        }
    }
    let layouts = lb.build()?;

    let window = SubmenuBuilder::new(app, "Window")
        .item(&PredefinedMenuItem::minimize(app, None)?)
        .item(&PredefinedMenuItem::fullscreen(app, None)?)
        .build()?;

    let help = SubmenuBuilder::new(app, "Help")
        .item(&mi(app, "shortcuts-help", "Keyboard Shortcuts", "CmdOrCtrl+/")?)
        .build()?;

    MenuBuilder::new(app)
        .items(&[&app_menu, &edit, &view, &pane, &browser, &apps, &agents, &layouts, &window, &help])
        .build()
}

/// Forward a menu activation to the frontend, which routes it through the same
/// shortcut bus as the DOM listener. Predefined items (copy/quit/...) are handled
/// natively; emitting their ids is harmless (no frontend handler matches).
pub fn on_event<R: Runtime>(app: &AppHandle<R>, id: &str) {
    let _ = app.emit("even://menu", id);
}

/// Rebuild the menu with the current saved-layout names and apply it. The
/// frontend calls this whenever its layouts change (add / rename / remove), so the
/// native Layouts submenu always mirrors the real saved layouts.
#[tauri::command]
pub fn menu_set_layouts(app: AppHandle, names: Vec<String>) -> Result<(), String> {
    let menu = build(&app, &names).map_err(|e| e.to_string())?;
    app.set_menu(menu).map_err(|e| e.to_string())?;
    Ok(())
}
