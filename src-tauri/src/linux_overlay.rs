//! Linux: place child webviews (browser tabs, apps) at real pixel bounds.
//!
//! Tauri on Linux packs every `add_child` webview into the window's vertical
//! `GtkBox` with `pack_start(expand)`, so a browser tab does not sit over its
//! pane: the app webview and each child split the window height instead, and
//! wry's `set_bounds` is a no-op outside a `GtkFixed`. We move each child out of
//! that box into a `GtkOverlay` that wraps the main webview, and place it from
//! the overlay's `get-child-position` signal. That sets the allocation directly
//! without a size request, so a tab never pushes the window wider (margins or
//! `set_size_request` would, and the layout would chase its own growth). An
//! overlay child gets its own input window sized to its allocation, so clicks
//! outside a tab still reach the app.
//!
//! `reparent` (used to raise a tab on macOS) packs the webview back into the
//! box on Linux, so `raise` reorders inside the overlay instead.

use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use tauri::Webview;

thread_local! {
    // Main-thread only: GTK objects are not Send.
    static OVERLAY: RefCell<Option<gtk::Overlay>> = const { RefCell::new(None) };
    // Logical bounds per child widget (keyed by its GObject pointer).
    static BOUNDS: RefCell<HashMap<usize, gtk::gdk::Rectangle>> = RefCell::new(HashMap::new());
}

fn key(w: &gtk::Widget) -> usize {
    use gtk::glib::translate::ToGlibPtr;
    let p: *mut gtk::ffi::GtkWidget = w.to_glib_none().0;
    p as usize
}

/// Wrap the main webview in an overlay (once) and return it. `vbox` is the
/// window's content box; `child` is the webview being attached, so it is never
/// mistaken for the main one.
fn ensure_overlay(vbox: &gtk::Box, child: &gtk::Widget) -> Option<gtk::Overlay> {
    if let Some(o) = OVERLAY.with(|o| o.borrow().clone()) {
        if o.parent().is_some() {
            return Some(o);
        }
    }
    let main = vbox
        .children()
        .into_iter()
        .find(|w| w != child && w.is::<webkit2gtk::WebView>())?;
    let pos = vbox.child_position(&main);
    let overlay = gtk::Overlay::new();
    overlay.connect_get_child_position(|_, w| BOUNDS.with(|b| b.borrow().get(&key(w)).copied()));
    // `main` holds a strong ref, so removing it from the box keeps it alive.
    vbox.remove(&main);
    overlay.add(&main);
    vbox.pack_start(&overlay, true, true, 0);
    vbox.reorder_child(&overlay, pos);
    overlay.show();
    main.show();
    OVERLAY.with(|o| *o.borrow_mut() = Some(overlay.clone()));
    Some(overlay)
}

/// Move `child` from the window box into the overlay, on top. No-op unless its
/// parent is the box (fresh from add_child, or put back by a reparent).
fn adopt(child: &gtk::Widget) {
    let Some(vbox) = child.parent().and_then(|p| p.downcast::<gtk::Box>().ok()) else {
        return;
    };
    let Some(overlay) = ensure_overlay(&vbox, child) else {
        return;
    };
    let visible = child.is_visible();
    vbox.remove(child);
    let k = key(child);
    // A reparent can bring the same widget back; connect the cleanup only once.
    if BOUNDS.with(|b| !b.borrow().contains_key(&k)) {
        child.connect_destroy(move |_| {
            BOUNDS.with(|b| b.borrow_mut().remove(&k));
        });
    }
    overlay.add_overlay(child);
    child.set_visible(visible);
}

fn store(w: &gtk::Widget, x: f64, y: f64, width: f64, height: f64, scale: f64) -> bool {
    let s = if scale > 0.0 { scale } else { 1.0 };
    let l = |v: f64| (v / s).round() as i32;
    let rect = gtk::gdk::Rectangle::new(l(x), l(y), l(width).max(1), l(height).max(1));
    BOUNDS.with(|b| b.borrow_mut().insert(key(w), rect) != Some(rect))
}

/// Move a freshly created child webview into the overlay at physical bounds.
pub fn attach(wv: &Webview, x: f64, y: f64, w: f64, h: f64) {
    let scale = wv.window().scale_factor().unwrap_or(1.0);
    let _ = wv.with_webview(move |pw| {
        let child: gtk::Widget = pw.inner().upcast();
        adopt(&child);
        store(&child, x, y, w, h, scale);
    });
}

/// Reposition a child webview (physical pixels, relative to the app webview).
pub fn set_bounds(wv: &Webview, x: f64, y: f64, w: f64, h: f64) {
    let scale = wv.window().scale_factor().unwrap_or(1.0);
    let _ = wv.with_webview(move |pw| {
        let child: gtk::Widget = pw.inner().upcast();
        adopt(&child);
        if store(&child, x, y, w, h, scale) {
            // Re-run the overlay's allocation so get-child-position is asked again.
            if let Some(p) = child.parent() {
                p.queue_resize();
            }
        }
    });
}

/// Bring a child webview to the front of the overlay (later overlays draw on top).
pub fn raise(wv: &Webview) {
    let _ = wv.with_webview(move |pw| {
        let child: gtk::Widget = pw.inner().upcast();
        adopt(&child);
        if let Some(o) = child.parent().and_then(|p| p.downcast::<gtk::Overlay>().ok()) {
            o.reorder_overlay(&child, -1);
        }
    });
}
