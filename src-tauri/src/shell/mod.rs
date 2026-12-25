//! The resident shell: docking, tray, show/hide/quit.

pub mod dock;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod fit;
pub mod tray;
pub mod webview;

use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const MAIN: &str = "main";

pub fn is_shown<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.get_webview_window(MAIN).and_then(|w| w.is_visible().ok()).unwrap_or(false)
}

/// Reserve the strip again, then show the panel.
pub fn show<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window(MAIN) {
        webview::set_visible(app, true);
        dock::set_visible(true);
        let _ = w.show();
        let _ = w.set_focus();
    }
    tray::sync(app);
}

/// Close = hide to tray and give the strip back.
pub fn hide<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window(MAIN) {
        let _ = w.hide();
        webview::set_visible(app, false);
    }
    dock::set_visible(false);
    tray::sync(app);
}

pub fn toggle<R: Runtime>(app: &AppHandle<R>) {
    if is_shown(app) { hide(app) } else { show(app) }
}

pub fn open_settings<R: Runtime>(app: &AppHandle<R>) {
    show(app);
    let _ = app.emit_to(MAIN, "open-settings", ());
}

/// Tray Quit: the only way the app fully exits.
pub fn quit<R: Runtime>(app: &AppHandle<R>) {
    dock::remove();
    app.exit(0);
}
