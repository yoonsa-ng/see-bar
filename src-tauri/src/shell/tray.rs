//! Tray residency: left-click toggles the panel; the icon carries a
//! lock-state dot (gray = locked, green = unlocked) and a low-balance badge.

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager, Runtime};

const TRAY_ID: &str = "main";
const GRAY: [u8; 3] = [0x8b, 0x92, 0x9c];
const GREEN: [u8; 3] = [0x5f, 0xd3, 0x8d];
const AMBER: [u8; 3] = [0xf0, 0xb4, 0x4c];

struct TrayItems<R: Runtime> {
    toggle: MenuItem<R>,
    lock: MenuItem<R>,
}

pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let toggle = MenuItem::with_id(app, "toggle", "Hide panel", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?;
    let lock = MenuItem::with_id(app, "lock", "Lock now", false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit See Bar", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &toggle,
            &settings,
            &PredefinedMenuItem::separator(app)?,
            &lock,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("See Bar — locked")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "toggle" => super::toggle(app),
            "settings" => super::open_settings(app),
            "lock" => crate::session::lock("tray"),
            "quit" => super::quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                super::toggle(tray.app_handle());
            }
        });
    if let Some(icon) = dotted_icon(app, GRAY, false) {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    app.manage(TrayItems { toggle, lock });
    Ok(())
}

/// Keep the menu's Show/Hide label in step with the panel.
pub fn sync<R: Runtime>(app: &AppHandle<R>) {
    if let Some(items) = app.try_state::<TrayItems<R>>() {
        let label = if super::is_shown(app) { "Hide panel" } else { "Show panel" };
        let _ = items.toggle.set_text(label);
    }
}

/// Gray dot + "Lock now" disabled while locked; green + enabled while unlocked.
static LOCKED: AtomicBool = AtomicBool::new(true);
static LOW: AtomicBool = AtomicBool::new(false);

/// Gray dot + "Lock now" disabled while locked; green + enabled while unlocked.
pub fn set_locked<R: Runtime>(app: &AppHandle<R>, locked: bool) {
    LOCKED.store(locked, Ordering::SeqCst);
    redraw(app);
    if let Some(items) = app.try_state::<TrayItems<R>>() {
        let _ = items.lock.set_enabled(!locked);
    }
}

/// Amber badge while any key is below its low-balance threshold.
pub fn set_low<R: Runtime>(app: &AppHandle<R>, low: bool) {
    if LOW.swap(low, Ordering::SeqCst) != low {
        redraw(app);
    }
}

fn redraw<R: Runtime>(app: &AppHandle<R>) {
    let (locked, low) = (LOCKED.load(Ordering::SeqCst), LOW.load(Ordering::SeqCst));
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_icon(dotted_icon(app, if locked { GRAY } else { GREEN }, low));
        let tip = format!(
            "See Bar — {}{}",
            if locked { "locked" } else { "unlocked" },
            if low { " · a key is running low" } else { "" }
        );
        let _ = tray.set_tooltip(Some(tip.as_str()));
    }
}

/// The app icon with a lock-state dot bottom-right and, when `badge`, an
/// amber low-balance badge top-right.
fn dotted_icon<R: Runtime>(app: &AppHandle<R>, rgb: [u8; 3], badge: bool) -> Option<Image<'static>> {
    let base = app.default_window_icon()?;
    let (w, h) = (base.width(), base.height());
    let mut px = base.rgba().to_vec();
    let r = w.min(h) as f32 * 0.24;
    let ring = r + (w as f32 / 24.0).max(1.0);
    let mut dot = |cx: f32, cy: f32, rgb: [u8; 3]| {
        for y in 0..h {
            for x in 0..w {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let i = ((y * w + x) * 4) as usize;
                if d <= r {
                    px[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                } else if d <= ring {
                    px[i..i + 4].copy_from_slice(&[0x11, 0x13, 0x16, 255]);
                }
            }
        }
    };
    dot(w as f32 - r - 0.5, h as f32 - r - 0.5, rgb);
    if badge {
        dot(w as f32 - r - 0.5, r + 0.5, AMBER);
    }
    Some(Image::new_owned(px, w, h))
}
