//! The assistant in its own window ("detached"), beside the workspace.
//!
//! The main window stays the one place that runs the conversation (it holds
//! the chat store, the routines and the phone mirrors); this window shows a
//! live copy and sends what the user does back to it (src/lib/chatMirror.ts).
//! It is Even's own interface, so its label is on the `own_ui` list, and it
//! only ever loads Even's own page.

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

pub(crate) const LABEL: &str = "assistant";
/// Told to the main window: `true` when the window opened, `false` when the
/// user closed it (the assistant goes back into the main window).
const EVENT: &str = "even-assistant-window";

const MIN: (f64, f64) = (560.0, 480.0);
const DEFAULT: (f64, f64) = (860.0, 820.0);

/// Where the window was last, in logical pixels.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// A monitor's area in logical pixels.
type Area = Bounds;

/// Enough of the title bar is on a screen to grab it.
fn reachable(b: &Bounds, areas: &[Area]) -> bool {
    areas.iter().any(|a| {
        let shown = (b.x + b.w).min(a.x + a.w) - b.x.max(a.x);
        shown >= 120.0 && b.y >= a.y - 1.0 && b.y + 40.0 <= a.y + a.h
    })
}

/// The saved place if it can still be reached; else centered on a screen the
/// main window is not on; else against the right edge of the only one.
fn place(saved: Option<Bounds>, areas: &[Area], main: usize) -> Option<Bounds> {
    if let Some(b) = saved {
        let sane = [b.x, b.y, b.w, b.h].iter().all(|v| v.is_finite());
        if sane && reachable(&b, areas) {
            return Some(Bounds { w: b.w.max(MIN.0), h: b.h.max(MIN.1), ..b });
        }
    }
    let other = areas.iter().enumerate().find(|(i, _)| *i != main).map(|(_, a)| a);
    let a = other.or_else(|| areas.get(main))?;
    let w = DEFAULT.0.min(a.w - 40.0).max(MIN.0);
    let h = DEFAULT.1.min(a.h - 80.0).max(MIN.1);
    let x = if other.is_some() { a.x + (a.w - w) / 2.0 } else { a.x + a.w - w - 20.0 };
    Some(Bounds { x, y: a.y + (a.h - h) / 2.0, w, h })
}

fn show(w: &tauri::WebviewWindow) {
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
}

/// Open the assistant's window, or bring it forward when it is open.
/// Async: creating a webview from a sync command blocks WebView2.
#[tauri::command]
pub async fn assistant_window_open(app: AppHandle, bounds: Option<Bounds>, focus: Option<bool>) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(LABEL) {
        if focus != Some(false) {
            show(&w);
        }
        let _ = app.emit(EVENT, true);
        return Ok(());
    }
    let main = app.get_window("main").ok_or("no main window")?;
    let here = main.current_monitor().ok().flatten().map(|m| *m.position());
    let monitors = main.available_monitors().unwrap_or_default();
    let areas: Vec<Area> = monitors
        .iter()
        .map(|m| {
            let s = m.scale_factor();
            let (p, z) = (m.position().to_logical::<f64>(s), m.size().to_logical::<f64>(s));
            Area { x: p.x, y: p.y, w: z.width, h: z.height }
        })
        .collect();
    let at = monitors.iter().position(|m| Some(*m.position()) == here).unwrap_or(0);

    // Placed as it is made: a window made on one screen and moved to another
    // with a different scale kept its page laid out for the first.
    let spot = place(bounds, &areas, at);
    let size = spot.as_ref().map_or(DEFAULT, |p| (p.w, p.h));
    let b = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::App("index.html".into()))
        .title("Even Assistant")
        .min_inner_size(MIN.0, MIN.1)
        .inner_size(size.0, size.1)
        .focused(focus != Some(false))
        .visible(false)
        .background_color(tauri::window::Color(1, 20, 35, 255));
    #[cfg(target_os = "macos")]
    let b = b.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    let b = match &spot {
        Some(p) => b.position(p.x, p.y),
        None => b,
    };
    let w = b.build().map_err(|e| e.to_string())?;
    let _ = w.show();
    if focus != Some(false) {
        let _ = w.set_focus();
    } else if main.is_visible().unwrap_or(false) {
        // Showing a window brings it forward; at launch the workspace stays in front.
        let _ = main.set_focus();
    }
    let _ = app.emit(EVENT, true);
    Ok(())
}

/// Close the window: the assistant goes back into the main window.
#[tauri::command]
pub async fn assistant_window_close(app: AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.destroy();
    }
    let _ = app.emit(EVENT, false);
}

#[tauri::command]
pub async fn assistant_window_is_open(app: AppHandle) -> bool {
    app.get_window(LABEL).is_some()
}

/// Bring the workspace forward (from the assistant's window).
#[tauri::command]
pub async fn main_window_show(app: AppHandle) {
    if let Some(w) = app.get_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// The user closed the assistant's window.
pub(crate) fn closed_by_user(app: &AppHandle) {
    let _ = app.emit(EVENT, false);
}

/// The main window is gone: nothing runs the conversation any more, and a
/// window left over would keep Even from quitting.
pub(crate) fn main_gone(app: &AppHandle) {
    if let Some(w) = app.get_window(LABEL) {
        let _ = w.destroy();
    }
}

pub(crate) fn focused<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.get_window(LABEL).is_some_and(|w| w.is_focused().unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPTOP: Area = Area { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 };
    const SIDE: Area = Area { x: 1512.0, y: -200.0, w: 2560.0, h: 1440.0 };

    #[test]
    fn the_saved_place_is_kept_while_a_screen_shows_it() {
        let b = Bounds { x: 1700.0, y: 0.0, w: 900.0, h: 700.0 };
        assert_eq!(place(Some(b), &[LAPTOP, SIDE], 0), Some(b));
        // That screen was unplugged: back on the one that is left.
        let p = place(Some(b), &[LAPTOP], 0).unwrap();
        assert!(reachable(&p, &[LAPTOP]) && p.x + p.w <= LAPTOP.w);
    }

    #[test]
    fn first_time_it_goes_to_the_other_screen() {
        let p = place(None, &[LAPTOP, SIDE], 0).unwrap();
        assert!(p.x >= SIDE.x && p.x + p.w <= SIDE.x + SIDE.w, "{p:?}");
        let p = place(None, &[LAPTOP, SIDE], 1).unwrap();
        assert!(p.x + p.w <= LAPTOP.w, "{p:?}");
        let p = place(None, &[LAPTOP], 0).unwrap();
        assert!(p.x > 0.0 && p.x + p.w <= LAPTOP.w && p.y >= 0.0, "{p:?}");
    }

    #[test]
    fn a_title_bar_above_the_screen_is_not_reachable() {
        let nan = Bounds { x: f64::NAN, y: 0.0, w: 900.0, h: 700.0 };
        assert!(reachable(&place(Some(nan), &[LAPTOP], 0).unwrap(), &[LAPTOP]));
        assert!(!reachable(&Bounds { x: 10.0, y: -300.0, w: 900.0, h: 700.0 }, &[LAPTOP]));
        assert!(place(None, &[], 0).is_none());
    }
}
