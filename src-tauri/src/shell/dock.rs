//! Left-edge AppBar docking.
//!
//! The panel registers with Explorer as an AppBar (`SHAppBarMessage`) so its
//! strip of the primary monitor is *reserved*: maximized windows shrink to
//! avoid it. Everything here runs on the main (window) thread. The window
//! subclass never takes the `DOCK` lock: it only posts `WM_APP_REAPPLY` to
//! itself, so `apply` can never be re-entered while it holds the lock.
//!
//! Shell replacements don't all take AppBars: WinRust does after 0.9.0. Where
//! they don't, the panel fits itself between the edges their bar keeps free, and
//! `fit` keeps maximized windows beside it. Either way it doesn't raise itself
//! again there, so the bar and its menus stay over it, and the watchdog looks for
//! fullscreen apps, which only Explorer reports.
//!
//! Mac and Linux place the panel their own way: `dock_mac` and `dock_linux`.

#[cfg(windows)]
use super::fit;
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
    #[cfg(any(not(target_os = "macos"), test))]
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

#[cfg(any(windows, test))]
/// Where the panel goes when no shell takes AppBars: the left edge, as high
/// as the work area, so it ends where the shell's own bar begins. The work
/// area's left edge counts only when such a bar is there to have set it.
fn unreserved(mon: Rect, work: Rect, has_bar: bool, width: i32) -> Rect {
    let left = if has_bar { work.0 } else { mon.0 };
    (left, work.1, left + width, work.3)
}

#[cfg(any(windows, test))]
/// Whether the window in front is a fullscreen app: it covers the monitor and
/// isn't the desktop, or a normal maximized window (`framed_max`), which also
/// covers it when the shell's bar hides itself.
fn is_fullscreen(win: Rect, mon: Rect, framed_max: bool, class: &str) -> bool {
    let covers = win.0 <= mon.0 && win.1 <= mon.1 && win.2 >= mon.2 && win.3 >= mon.3;
    covers && !framed_max && !["Progman", "WorkerW", "RustExplorer", "Shell_TrayWnd"].contains(&class)
}

#[cfg(windows)]
pub use win::{is_fullscreen_window, primary_rects};

static DOCK: Mutex<Option<Dock>> = Mutex::new(None);
// Read from the subclass proc and the panic hook without the lock.
static HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static REGISTERED: AtomicBool = AtomicBool::new(false);
static FULLSCREEN: AtomicBool = AtomicBool::new(false);
/// Watchdog checks in a row that found our registered strip missing.
static MISSED: AtomicU32 = AtomicU32::new(0);
#[cfg(windows)]
static CALLBACK_MSG: AtomicU32 = AtomicU32::new(0);
#[cfg(windows)]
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

/// The panel's native window: an HWND, an `NSWindow*` or a `GtkApplicationWindow*`.
pub fn native<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>) -> tauri::Result<isize> {
    #[cfg(windows)]
    return Ok(w.hwnd()?.0 as isize);
    #[cfg(target_os = "macos")]
    return Ok(w.ns_window()? as isize);
    #[cfg(target_os = "linux")]
    {
        use gtk::glib::translate::ToGlibPtr;
        // Kept alive for good: the panel lives as long as the app.
        let ptr: *mut gtk::ffi::GtkApplicationWindow = w.gtk_window()?.to_glib_full();
        Ok(ptr as isize)
    }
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
    #[cfg(windows)]
    fit::set(None);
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
/// dropped it, a fullscreen app reset it, ...), register again. Explorer turns
/// down a second registration of the same window, so the old one goes first;
/// and if that doesn't help, the tries get rarer instead of moving windows
/// around every 2 s.
pub fn check() {
    with_dock(|d| {
        if !d.cfg.enabled || !d.visible {
            return;
        }
        if win::reservation_holds(d) {
            MISSED.store(0, Ordering::SeqCst);
            if !win::explorer_reports() {
                let now = win::fullscreen_in_front();
                if FULLSCREEN.swap(now, Ordering::SeqCst) != now {
                    win::apply(d, false);
                }
            }
        } else {
            if REGISTERED.load(Ordering::SeqCst) {
                if !(MISSED.fetch_add(1, Ordering::SeqCst) + 1).is_power_of_two() {
                    return;
                }
                win::remove(d.hwnd);
            } else {
                FULLSCREEN.store(win::fullscreen_in_front(), Ordering::SeqCst);
            }
            d.last_reserved = None;
            win::apply(d, true);
        }
    });
}

/// Every 2 s, looks at where things are, which costs a few system calls. The
/// window's own thread (and with it the web view) is only woken when something
/// moved, while a lost strip is being won back, and once a minute regardless.
pub fn spawn_watchdog<R: tauri::Runtime>(app: tauri::AppHandle<R>) {
    #[cfg(windows)]
    fit::spawn();
    // Elsewhere a look around needs the window's own thread, and costs little.
    #[cfg(not(windows))]
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            if app.run_on_main_thread(check).is_err() {
                break;
            }
        }
    });
    #[cfg(windows)]
    std::thread::spawn(move || {
        let mut last = None;
        for round in 0u32.. {
            std::thread::sleep(std::time::Duration::from_secs(2));
            fit::check();
            let now = win::scene();
            if !needs_check(last.as_ref(), &now, MISSED.load(Ordering::SeqCst), round) {
                continue;
            }
            last = Some(now);
            if app.run_on_main_thread(check).is_err() {
                break;
            }
        }
    });
}

#[cfg(any(windows, test))]
/// Everything `check` decides from.
#[derive(Debug, Clone, PartialEq, Default)]
struct Scene {
    shown: bool,
    registered: bool,
    topmost: bool,
    fullscreen: bool,
    panel: Rect,
    monitor: Rect,
    work: Rect,
    dpi: u32,
}

#[cfg(any(windows, test))]
fn needs_check(last: Option<&Scene>, now: &Scene, missed: u32, round: u32) -> bool {
    last != Some(now) || (now.shown && (missed > 0 || round % 30 == 29))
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
        FindWindowW, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsWindowVisible, IsZoomed,
        PBT_APMSUSPEND, PostMessageW, RegisterWindowMessageW, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WM_ACTIVATE, WM_APP, WM_DISPLAYCHANGE,
        WM_DPICHANGED, WM_POWERBROADCAST, WM_WINDOWPOSCHANGED, WM_WTSSESSION_CHANGE, WS_CAPTION,
        WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WTS_SESSION_LOCK,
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

    /// Never takes the focus, and leaves the windows it owns alone: with a
    /// hidden IME window attached, Windows reports success but doesn't make
    /// the panel topmost again unless owned windows are left out.
    const STAY: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0);

    /// `primary` as plain numbers: monitor, work area, scale.
    pub fn primary_rects() -> (Rect, Rect, f64) {
        let (mon, work, scale) = primary();
        (tuple(mon), tuple(work), scale)
    }

    fn tuple(r: RECT) -> Rect {
        (r.left, r.top, r.right, r.bottom)
    }

    /// `is_fullscreen` for window `h` at `r`.
    pub fn is_fullscreen_window(h: HWND, r: Rect, mon: Rect) -> bool {
        unsafe {
            let caption = WS_CAPTION.0 as isize;
            let framed_max = IsZoomed(h).as_bool() && GetWindowLongPtrW(h, GWL_STYLE) & caption == caption;
            let mut name = [0u16; 64];
            let n = GetClassNameW(h, &mut name).max(0) as usize;
            is_fullscreen(r, mon, framed_max, &String::from_utf16_lossy(&name[..n]))
        }
    }

    fn is_topmost(h: HWND) -> bool {
        unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0 }
    }

    /// WinRust's bar is up.
    fn has_shell_bar() -> bool {
        unsafe { FindWindowW(w!("topbar"), None).is_ok_and(|b| IsWindowVisible(b).as_bool()) }
    }

    /// AppBars are Explorer's, which also tells them about fullscreen apps.
    /// WinRust takes them under the same window name and says nothing of those.
    pub fn explorer_reports() -> bool {
        unsafe {
            let Ok(bar) = FindWindowW(w!("topbar"), None) else { return true };
            let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) else { return false };
            let pid = |h| {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                pid
            };
            pid(bar) != pid(tray)
        }
    }

    /// Whether the shell takes the panel as an AppBar, or has it already. A
    /// shell that knows the window turns down a second ABM_NEW, and WinRust
    /// says "TaskbarCreated" without having forgotten it; ABM_SETPOS tells
    /// that from a shell without AppBars, which answers 0 to everything.
    pub fn register(abd: &mut APPBARDATA) -> bool {
        unsafe { SHAppBarMessage(ABM_NEW, abd) != 0 || SHAppBarMessage(ABM_SETPOS, abd) != 0 }
    }

    /// A fullscreen app is in front on the panel's monitor. Overlays such as
    /// screenshot tools (tool windows) don't count.
    pub fn fullscreen_in_front() -> bool {
        unsafe {
            let h = GetForegroundWindow();
            // Nearly every window fails this, so it goes first.
            let mut r = RECT::default();
            if h.is_invalid() || GetWindowRect(h, &mut r).is_err() {
                return false;
            }
            let (mon, _, _) = primary();
            if r.left > mon.left || r.top > mon.top || r.right < mon.right || r.bottom < mon.bottom {
                return false;
            }
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return false;
            }
            if GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize != 0 {
                return false;
            }
            is_fullscreen_window(h, tuple(r), tuple(mon))
        }
    }

    pub fn scene() -> Scene {
        let h = hwnd(HWND_RAW.load(Ordering::SeqCst));
        let mut s = Scene { registered: REGISTERED.load(Ordering::SeqCst), ..Default::default() };
        unsafe {
            if !IsWindowVisible(h).as_bool() {
                return s;
            }
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            let (mon, work, scale) = primary_rects();
            s.shown = true;
            s.topmost = is_topmost(h);
            (s.panel, s.monitor, s.work, s.dpi) = (tuple(r), mon, work, (scale * 96.0).round() as u32);
        }
        // To an AppBar, Explorer tells about fullscreen apps itself.
        s.fullscreen = !(s.registered && explorer_reports()) && fullscreen_in_front();
        s
    }

    fn px(logical: u32, scale: f64) -> i32 {
        (logical as f64 * scale).round() as i32
    }

    pub fn apply(d: &mut Dock, force: bool) {
        let h = hwnd(d.hwnd);
        let (mon, work, scale) = primary();
        let wants_top = d.cfg.topmost || d.hover;
        let on_top = wants_top && !FULLSCREEN.load(Ordering::SeqCst);
        // Behind a fullscreen app means at the bottom: merely not topmost
        // would leave the panel over a borderless game.
        let z = if on_top {
            HWND_TOPMOST
        } else if wants_top {
            HWND_BOTTOM
        } else {
            HWND_NOTOPMOST
        };
        let window_px = px(d.window_logical(), scale);

        if !d.cfg.enabled {
            // --no-dock: a floating window; keep its position and height.
            unsafe {
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                let _ = SetWindowPos(h, Some(z), 0, 0, window_px, r.bottom - r.top, STAY | SWP_NOMOVE);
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
                abd.rc = rc;
                if register(&mut abd) {
                    REGISTERED.store(true, Ordering::SeqCst);
                }
                d.last_reserved = None;
            }
            let registered = REGISTERED.load(Ordering::SeqCst);
            match d.last_reserved {
                _ if !registered => {
                    let has_bar = has_shell_bar();
                    let (left, top, right, bottom) = unreserved(tuple(mon), tuple(work), has_bar, reserve_px);
                    rc = RECT { left, top, right, bottom };
                    // Without a bar, a shell is just starting up: wait and see.
                    if has_bar {
                        fit::set(Some(fit::Strip { edge: left, width: reserve_px }));
                    }
                }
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
            if registered {
                fit::set(None);
            }
            // Beside a shell other than Explorer, raising the panel each time
            // would cover that shell's own menus.
            let keep_order = !(registered && explorer_reports()) && on_top && is_topmost(h);
            let flags = if keep_order { STAY | SWP_NOZORDER } else { STAY };
            let _ = SetWindowPos(h, Some(z), rc.left, rc.top, window_px, rc.bottom - rc.top, flags);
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

#[cfg(target_os = "macos")]
#[path = "dock_mac.rs"]
mod win;
#[cfg(target_os = "macos")]
pub use win::ON_POINTER;

#[cfg(target_os = "linux")]
#[path = "dock_linux.rs"]
mod win;
#[cfg(target_os = "linux")]
pub use win::before_gtk;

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
    fn without_appbars_it_ends_at_the_shells_bar() {
        let mon = (0, 0, 7680, 2160);
        // Bar along the bottom, the top, the left; then one that auto-hides.
        assert_eq!(unreserved(mon, (0, 0, 7680, 2088), true, 540), (0, 0, 540, 2088));
        assert_eq!(unreserved(mon, (0, 72, 7680, 2160), true, 540), (0, 72, 540, 2160));
        assert_eq!(unreserved(mon, (72, 0, 7680, 2160), true, 540), (72, 0, 612, 2160));
        assert_eq!(unreserved(mon, mon, true, 540), (0, 0, 540, 2160));
        // No bar: a left inset is our own strip, left over from Explorer.
        assert_eq!(unreserved(mon, (540, 0, 7680, 2160), false, 540), (0, 0, 540, 2160));
    }

    #[test]
    fn only_real_fullscreen_apps_count() {
        let mon = (0, 0, 7680, 2160);
        assert!(is_fullscreen(mon, mon, false, "UnityWndClass"));
        assert!(is_fullscreen((-1, -1, 7681, 2161), mon, false, "Chrome_WidgetWin_1"));
        // Maximized above a bar, maximized over a hidden one, another monitor.
        assert!(!is_fullscreen((-8, -8, 7688, 2096), mon, true, "Notepad"));
        assert!(!is_fullscreen((-8, -8, 7688, 2168), mon, true, "Notepad"));
        assert!(!is_fullscreen((7680, 0, 11520, 2160), mon, false, "UnityWndClass"));
        // The desktop is as large as the screen.
        assert!(!is_fullscreen(mon, mon, false, "Progman"));
        assert!(!is_fullscreen(mon, mon, false, "RustExplorer"));
    }

    #[test]
    fn the_watchdog_acts_only_on_change() {
        let a = Scene { shown: true, panel: (0, 0, 540, 2088), ..Default::default() };
        assert!(needs_check(None, &a, 0, 0), "first look");
        assert!(!needs_check(Some(&a), &a, 0, 1));
        assert!(needs_check(Some(&a), &Scene { fullscreen: true, ..a.clone() }, 0, 1));
        assert!(needs_check(Some(&a), &Scene { work: (0, 0, 7680, 2088), ..a.clone() }, 0, 1));
        assert!(needs_check(Some(&a), &a, 1, 1), "a lost strip keeps being tried");
        assert!(needs_check(Some(&a), &a, 0, 29), "once a minute regardless");
        let hidden = Scene::default();
        assert!(!needs_check(Some(&hidden), &hidden, 3, 29), "nothing to do while hidden");
    }

    /// On a hidden desktop, stand-ins for a shell without AppBars, for WinRust
    /// (its bar owns the taskbar's window name) and for Explorer.
    #[cfg(windows)]
    #[test]
    fn registers_with_each_kind_of_shell() {
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::DataExchange::COPYDATASTRUCT;
        use windows::Win32::UI::Shell::{ABM_NEW, ABM_REMOVE, ABM_SETPOS, APPBARDATA};
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::{PCWSTR, w};

        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateDesktopW(name: PCWSTR, a: *const u8, b: *const u8, flags: u32, access: u32, sa: *const u8) -> isize;
            fn SetThreadDesktop(desk: isize) -> i32;
        }
        static TAKES: AtomicBool = AtomicBool::new(false);
        static KNOWN: AtomicBool = AtomicBool::new(false);
        static ASKED: AtomicU32 = AtomicU32::new(0);
        // Answers as WinRust's bar does: a known window can't register again.
        unsafe extern "system" fn tray(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if m != WM_COPYDATA {
                return unsafe { DefWindowProcW(h, m, wp, lp) };
            }
            ASKED.fetch_add(1, Ordering::SeqCst);
            let asked = unsafe {
                let c = &*(lp.0 as *const COPYDATASTRUCT);
                (c.lpData as *const u8).add(0x28).cast::<u32>().read_unaligned()
            };
            let yes = TAKES.load(Ordering::SeqCst)
                && match asked {
                    ABM_NEW => !KNOWN.swap(true, Ordering::SeqCst),
                    ABM_SETPOS => KNOWN.load(Ordering::SeqCst),
                    ABM_REMOVE => KNOWN.swap(false, Ordering::SeqCst),
                    _ => false,
                };
            LRESULT(yes as isize)
        }

        std::thread::spawn(|| unsafe {
            let desk = CreateDesktopW(w!("see-bar-test"), std::ptr::null(), std::ptr::null(), 0, 0x1000_0000, std::ptr::null());
            assert!(desk != 0 && SetThreadDesktop(desk) != 0, "no hidden desktop");
            let window = |class: PCWSTR, f: WNDPROC| {
                RegisterClassW(&WNDCLASSW { lpfnWndProc: f, lpszClassName: class, ..Default::default() });
                CreateWindowExW(WINDOW_EX_STYLE(0), class, None, WS_POPUP, 0, 0, 9, 9, None, None, None, None).unwrap()
            };
            window(w!("Shell_TrayWnd"), Some(tray));
            assert!(win::explorer_reports(), "no WinRust bar: Explorer");
            window(w!("topbar"), Some(tray));
            assert!(!win::explorer_reports(), "WinRust answers for the taskbar");

            let mut abd = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: window(w!("panel"), Some(tray)), ..Default::default() };
            assert!(!win::register(&mut abd), "a shell without AppBars");
            assert_eq!(ASKED.load(Ordering::SeqCst), 2, "the stand-in was asked, not the real shell");
            TAKES.store(true, Ordering::SeqCst);
            assert!(win::register(&mut abd), "a shell with them");
            assert!(win::register(&mut abd), "asked again after TaskbarCreated: still registered");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn width_is_clamped() {
        assert_eq!(clamp_width(100), MIN_WIDTH);
        assert_eq!(clamp_width(5000), MAX_WIDTH);
        assert_eq!(clamp_width(420), 420);
    }
}
