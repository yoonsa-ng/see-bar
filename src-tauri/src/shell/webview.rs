//! The web view's memory: small while nobody uses the panel, and suspended
//! (no timers, no drawing) while the panel is hidden.
//!
//! Low memory lets Windows move the page's memory to disk, so the panel asks
//! for it only while the vault is locked and no key or form is open.

#[cfg(windows)]
use tauri::Manager;
use tauri::{AppHandle, Runtime};

/// The page says it is idle (`true`) or in use again. Best effort.
pub fn rest<R: Runtime>(app: &AppHandle<R>, resting: bool) {
    if resting && !crate::shell::is_shown(app) {
        win::with(app, win::suspend);
    } else {
        win::with(app, move |c| win::set_low(c, resting));
    }
}

/// Goes with the window. The page learns of it, and once hidden asks for
/// `rest` as soon as it holds nothing secret.
pub fn set_visible<R: Runtime>(app: &AppHandle<R>, visible: bool) {
    win::with(app, move |c| win::set_visible(c, visible));
}

#[cfg(windows)]
mod win {
    use super::*;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        ICoreWebView2_3, ICoreWebView2_19, ICoreWebView2Controller,
    };
    use webview2_com::TrySuspendCompletedHandler;
    use windows::core::{Interface, Result};

    pub fn with<R: Runtime>(app: &AppHandle<R>, f: impl FnOnce(&ICoreWebView2Controller) -> Result<()> + Send + 'static) {
        if let Some(w) = app.get_webview_window(crate::shell::MAIN) {
            let _ = w.with_webview(move |v| {
                if let Err(e) = f(&v.controller()) {
                    eprintln!("web view: {e}");
                }
            });
        }
    }

    pub fn set_low(c: &ICoreWebView2Controller, low: bool) -> Result<()> {
        let level = if low { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL };
        unsafe { c.CoreWebView2()?.cast::<ICoreWebView2_19>()?.SetMemoryUsageTargetLevel(level) }
    }

    pub fn suspend(c: &ICoreWebView2Controller) -> Result<()> {
        unsafe {
            let done = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
            c.CoreWebView2()?.cast::<ICoreWebView2_3>()?.TrySuspend(&done)
        }
    }

    pub fn set_visible(c: &ICoreWebView2Controller, visible: bool) -> Result<()> {
        unsafe {
            if visible {
                let _ = c.CoreWebView2()?.cast::<ICoreWebView2_3>()?.Resume();
            }
            c.SetIsVisible(visible)
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    pub fn with<R: Runtime>(_: &AppHandle<R>, _: impl FnOnce(&())) {}
    pub fn set_low(_: &(), _: bool) {}
    pub fn suspend(_: &()) {}
    pub fn set_visible(_: &(), _: bool) {}
}
