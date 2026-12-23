//! Left-edge AppBar docking.
//!
//! The panel registers with Explorer as an AppBar (`SHAppBarMessage`) so its
//! strip of the primary monitor is *reserved*: maximized windows shrink to
//! avoid it. Everything here runs on the main (window) thread. The window
//! subclass never takes the `DOCK` lock: it only posts `WM_APP_REAPPLY` to
//! itself, so `apply` can never be re-entered while it holds the lock.

use serde::Serialize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

pub const TAB_WIDTH: u32 = 28;
pub const MIN_WIDTH: u32 = 300;
pub const MAX_WIDTH: u32 = 700;

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DockState {
    /// False when started with `--no-dock` (floating dev window).
    pub docked: bool,
    /// The window is currently the narrow tab.
    pub collapsed: bool,
    pub auto_collapse: bool,
    pub width: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct DockConfig {
    pub enabled: bool,
    pub width: u32,
    pub auto_collapse: bool,
    pub topmost: bool,
}

struct Dock {
    hwnd: isize,
    cfg: DockConfig,
    visible: bool,
    /// Expanded over other windows while auto-collapse is on.
    hover: bool,
    /// Live width while the user drags the panel's edge.
    preview: Option<u32>,
    /// Last ABM_SETPOS: (rect we asked for, rect Explorer granted), physical px.
    last_reserved: Option<(Rect, Rect)>,
}

impl Dock {
    fn reserved_logical(&self) -> u32 {
        if self.cfg.auto_collapse { TAB_WIDTH } else { self.cfg.width }
    }
    fn window_logical(&self) -> u32 {
        if self.cfg.auto_collapse && !self.hover {
            TAB_WIDTH
        } else {
            self.preview.unwrap_or(self.cfg.width)
        }
    }
    fn state(&self) -> DockState {
        DockState {
            docked: self.cfg.enabled,
            collapsed: self.cfg.auto_collapse && !self.hover,
            auto_collapse: self.cfg.auto_collapse,
            width: self.cfg.width,
        }
    }
}

type Rect = (i32, i32, i32, i32);

static DOCK: Mutex<Option<Dock>> = Mutex::new(None);
// Read from the subclass proc and the panic hook without the lock.
static HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static REGISTERED: AtomicBool = AtomicBool::new(false);
static FULLSCREEN: AtomicBool = AtomicBool::new(false);
static CALLBACK_MSG: AtomicU32 = AtomicU32::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn with_dock<R>(f: impl FnOnce(&mut Dock) -> R) -> Option<R> {
    let mut guard = DOCK.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut().map(f)
}

/// The panel window, for Hello prompts and clipboard ownership.
pub fn hwnd() -> isize {
    HWND_RAW.load(Ordering::SeqCst)
}

pub fn clamp_width(w: u32) -> u32 {
    w.clamp(MIN_WIDTH, MAX_WIDTH)
}

/// Takes over the window: tool-window style, subclass, first placement.
pub fn init(hwnd: isize, mut cfg: DockConfig) -> DockState {
    cfg.width = clamp_width(cfg.width);
    HWND_RAW.store(hwnd, Ordering::SeqCst);
    win::install(hwnd);
    let mut guard = DOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dock = guard.insert(Dock { hwnd, cfg, visible: true, hover: false, preview: None, last_reserved: None });
    win::apply(dock, true);
    dock.state()
}

pub fn state() -> Option<DockState> {
    with_dock(|d| d.state())
}

/// New settings from the panel. Changing width or collapse mode re-reserves.
pub fn configure(width: u32, auto_collapse: bool, topmost: bool) -> Option<DockState> {
    with_dock(|d| {
        // Turning auto-collapse on happens with the pointer over the panel:
        // stay open (floating) until it leaves, instead of folding under it.
        d.hover = auto_collapse && (d.hover || !d.cfg.auto_collapse);
        d.cfg.width = clamp_width(width);
        d.cfg.auto_collapse = auto_collapse;
        d.cfg.topmost = topmost;
        d.preview = None;
        win::apply(d, false);
        d.state()
    })
}

/// Hovering the tab expands the panel over other windows; leaving collapses it.
pub fn hover(on: bool) -> Option<DockState> {
    with_dock(|d| {
        if d.cfg.auto_collapse && d.hover != on {
            d.hover = on;
            win::apply(d, false);
        }
        d.state()
    })
}

/// Live resize while dragging the edge: moves the window only. The
/// reservation follows once the new width is saved (`configure`).
pub fn preview_width(width: u32) {
    with_dock(|d| {
        d.preview = Some(clamp_width(width));
        win::apply(d, false);
    });
}

pub fn set_visible(visible: bool) {
    with_dock(|d| {
        d.visible = visible;
        d.hover = false;
        if visible {
            win::apply(d, true);
        } else {
            remove_locked(d);
        }
    });
}

fn remove_locked(d: &mut Dock) {
    win::remove(d.hwnd);
    d.last_reserved = None;
}

/// Releases the strip (hide, quit, exit).
pub fn remove() {
    with_dock(remove_locked);
}

/// For the panic hook: no lock, atomics only.
pub fn emergency_remove() {
    let hwnd = HWND_RAW.load(Ordering::SeqCst);
    if hwnd != 0 {
        win::remove(hwnd);
    }
}

/// Called from the posted `WM_APP_REAPPLY`.
fn reapply(force: bool) {
    match DOCK.try_lock() {
        Ok(mut g) => {
            if let Some(d) = g.as_mut() {
                win::apply(d, force)
            }
        }
        // Should not happen (see module docs); try again on the next message.
        Err(_) => win::post_reapply(HWND_RAW.load(Ordering::SeqCst), force),
    }
}

/// Watchdog: if our reservation vanished from the work area (Explorer
/// dropped it, a fullscreen app reset it, ...), register again.
pub fn check() {
    with_dock(|d| {
        if d.cfg.enabled && d.visible && !win::reservation_holds(d) {
            REGISTERED.store(false, Ordering::SeqCst);
            d.last_reserved = None;
            win::apply(d, true);
        }
    });
}

pub fn spawn_watchdog<R: tauri::Runtime>(app: tauri::AppHandle<R>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if app.run_on_main_thread(check).is_err() {
            break;
        }
    });
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
    };
    use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Shell::{
        ABE_LEFT, ABM_ACTIVATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS,
        ABM_WINDOWPOSCHANGED, ABN_FULLSCREENAPP, ABN_POSCHANGED, ABN_STATECHANGE, APPBARDATA,
        DefSubclassProc, SHAppBarMessage, SetWindowSubclass,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, GetWindowRect, HWND_NOTOPMOST, HWND_TOPMOST,
        PostMessageW, RegisterWindowMessageW, SWP_NOACTIVATE, SWP_NOMOVE, SetWindowLongPtrW,
        PBT_APMSUSPEND, SetWindowPos, WM_ACTIVATE, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED,
        WM_POWERBROADCAST, WM_WINDOWPOSCHANGED, WM_WTSSESSION_CHANGE, WS_EX_APPWINDOW,
        WS_EX_TOOLWINDOW, WTS_SESSION_LOCK,
    };
    use windows::core::w;

    const WM_APP_REAPPLY: u32 = WM_APP + 0x41;
    const SUBCLASS_ID: usize = 0x4149_5452; // "AITR"

    fn hwnd(raw: isize) -> HWND {
        HWND(raw as *mut _)
    }

    fn appbar(raw: isize) -> APPBARDATA {
        APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd(raw),
            uCallbackMessage: CALLBACK_MSG.load(Ordering::SeqCst),
            uEdge: ABE_LEFT,
            ..Default::default()
        }
    }

    pub fn install(raw: isize) {
        unsafe {
            CALLBACK_MSG.store(RegisterWindowMessageW(w!("SeeBar.AppBar")), Ordering::SeqCst);
            TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::SeqCst);
            // Tool window: no taskbar button, no Alt-Tab entry.
            let ex = GetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE);
            let ex = (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
            SetWindowLongPtrW(hwnd(raw), GWL_EXSTYLE, ex);
            let _ = SetWindowSubclass(hwnd(raw), Some(subclass), SUBCLASS_ID, 0);
            // Windows lock → vault lock.
            let _ = WTSRegisterSessionNotification(hwnd(raw), NOTIFY_FOR_THIS_SESSION);
        }
    }

    pub fn post_reapply(raw: isize, force: bool) {
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(Some(hwnd(raw)), WM_APP_REAPPLY, WPARAM(force as usize), LPARAM(0));
            }
        }
    }

    /// Primary monitor rect (physical px) and its scale factor.
    fn primary() -> (RECT, RECT, f64) {
        unsafe {
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            (mi.rcMonitor, mi.rcWork, dx as f64 / 96.0)
        }
    }

    fn px(logical: u32, scale: f64) -> i32 {
        (logical as f64 * scale).round() as i32
    }

    pub fn apply(d: &mut Dock, force: bool) {
        let h = hwnd(d.hwnd);
        let (mon, _work, scale) = primary();
        let on_top = (d.cfg.topmost || d.hover) && !FULLSCREEN.load(Ordering::SeqCst);
        let z = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let window_px = px(d.window_logical(), scale);

        if !d.cfg.enabled {
            // --no-dock: a floating window; keep its position and height.
            unsafe {
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                let _ = SetWindowPos(h, Some(z), 0, 0, window_px, r.bottom - r.top, SWP_NOACTIVATE | SWP_NOMOVE);
            }
            return;
        }
        if !d.visible {
            return;
        }

        let reserve_px = px(d.reserved_logical(), scale);
        let wanted = (mon.left, mon.top, mon.left + reserve_px, mon.bottom);
        let mut rc = RECT { left: wanted.0, top: wanted.1, right: wanted.2, bottom: wanted.3 };

        unsafe {
            if !REGISTERED.load(Ordering::SeqCst) {
                let mut abd = appbar(d.hwnd);
                if SHAppBarMessage(ABM_NEW, &mut abd) != 0 {
                    REGISTERED.store(true, Ordering::SeqCst);
                }
                d.last_reserved = None;
            }
            match d.last_reserved {
                Some((w, granted)) if !force && w == wanted => {
                    rc = RECT { left: granted.0, top: granted.1, right: granted.2, bottom: granted.3 };
                }
                _ => {
                    let mut abd = appbar(d.hwnd);
                    abd.rc = rc;
                    SHAppBarMessage(ABM_QUERYPOS, &mut abd);
                    // Left edge: keep our width from wherever Explorer let us start.
                    abd.rc.right = abd.rc.left + reserve_px;
                    SHAppBarMessage(ABM_SETPOS, &mut abd);
                    rc = abd.rc;
                    d.last_reserved = Some((wanted, (rc.left, rc.top, rc.right, rc.bottom)));
                }
            }
            let _ = SetWindowPos(h, Some(z), rc.left, rc.top, window_px, rc.bottom - rc.top, SWP_NOACTIVATE);
        }
    }

    pub fn remove(raw: isize) {
        if REGISTERED.swap(false, Ordering::SeqCst) {
            let mut abd = appbar(raw);
            unsafe {
                SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
        }
    }

    pub fn reservation_holds(d: &Dock) -> bool {
        if !REGISTERED.load(Ordering::SeqCst) {
            return false;
        }
        let (mon, work, scale) = primary();
        // Allow a pixel of rounding slack.
        work.left >= mon.left + px(d.reserved_logical(), scale) - 1
    }

    fn notify(raw: isize, msg: u32) {
        if REGISTERED.load(Ordering::SeqCst) {
            let mut abd = appbar(raw);
            unsafe {
                SHAppBarMessage(msg, &mut abd);
            }
        }
    }

    unsafe extern "system" fn subclass(
        h: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        let raw = h.0 as isize;
        let cb = CALLBACK_MSG.load(Ordering::SeqCst);
        if cb != 0 && msg == cb {
            match wp.0 as u32 {
                ABN_POSCHANGED | ABN_STATECHANGE => post_reapply(raw, true),
                ABN_FULLSCREENAPP => {
                    FULLSCREEN.store(lp.0 != 0, Ordering::SeqCst);
                    post_reapply(raw, false);
                }
                _ => {}
            }
            return LRESULT(0);
        }
        let tc = TASKBAR_CREATED.load(Ordering::SeqCst);
        if tc != 0 && msg == tc {
            // Explorer restarted: every AppBar registration is gone.
            REGISTERED.store(false, Ordering::SeqCst);
            post_reapply(raw, true);
        }
        match msg {
            WM_APP_REAPPLY => {
                reapply(wp.0 != 0);
                return LRESULT(0);
            }
            WM_ACTIVATE => notify(raw, ABM_ACTIVATE),
            WM_WINDOWPOSCHANGED => notify(raw, ABM_WINDOWPOSCHANGED),
            WM_DPICHANGED | WM_DISPLAYCHANGE => post_reapply(raw, true),
            // Auto-lock on Windows lock and on sleep.
            WM_WTSSESSION_CHANGE if wp.0 as u32 == WTS_SESSION_LOCK => crate::session::lock("windows-locked"),
            WM_POWERBROADCAST if wp.0 as u32 == PBT_APMSUSPEND => crate::session::lock("sleep"),
            _ => {}
        }
        unsafe { DefSubclassProc(h, msg, wp, lp) }
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    pub fn install(_: isize) {}
    pub fn apply(_: &mut Dock, _: bool) {}
    pub fn remove(_: isize) {}
    pub fn post_reapply(_: isize, _: bool) {}
    pub fn reservation_holds(_: &Dock) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dock(auto_collapse: bool, hover: bool, preview: Option<u32>) -> Dock {
        Dock {
            hwnd: 0,
            cfg: DockConfig { enabled: true, width: 360, auto_collapse, topmost: true },
            visible: true,
            hover,
            preview,
            last_reserved: None,
        }
    }

    #[test]
    fn widths_by_mode() {
        let d = dock(false, false, None);
        assert_eq!((d.reserved_logical(), d.window_logical()), (360, 360));
        // Auto-collapse reserves only the tab; hover floats the full panel.
        let d = dock(true, false, None);
        assert_eq!((d.reserved_logical(), d.window_logical()), (TAB_WIDTH, TAB_WIDTH));
        assert!(d.state().collapsed);
        let d = dock(true, true, None);
        assert_eq!((d.reserved_logical(), d.window_logical()), (TAB_WIDTH, 360));
        // Dragging the edge resizes the window before the reservation follows.
        let d = dock(false, false, Some(500));
        assert_eq!((d.reserved_logical(), d.window_logical()), (360, 500));
    }

    #[test]
    fn width_is_clamped() {
        assert_eq!(clamp_width(100), MIN_WIDTH);
        assert_eq!(clamp_width(5000), MAX_WIDTH);
        assert_eq!(clamp_width(420), 420);
    }
}
