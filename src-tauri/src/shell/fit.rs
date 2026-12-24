//! Keeps maximized and snapped windows beside the panel where no shell
//! reserves its strip.
//!
//! WinRust doesn't take AppBars, and it owns the work area: a change to it is
//! put right within a second, three times a minute, for good. So the strip
//! isn't reserved there. Instead, a window that lands on the panel's edge is
//! made to start where the panel ends, the way WinRust itself keeps windows
//! off its dock. Windows moved like this get their place back when the panel
//! goes.
//!
//! One thread waits for windows to come to the front, and for the last few that
//! did to move. Under Explorer, which does reserve the strip, it watches nothing.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

type Rect = (i32, i32, i32, i32);

/// The panel's strip, physical px: it starts at `edge`, windows at `edge + width`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strip {
    pub edge: i32,
    pub width: i32,
}

/// A window we moved: where its left side was, and where we put it.
#[derive(Debug, Clone, Copy)]
struct Moved {
    from: i32,
    to: i32,
    /// When that was, and how often in a row it had to be done again at once.
    at: Instant,
    times: u32,
}

#[derive(Default)]
struct State {
    strip: Option<Strip>,
    moved: Option<HashMap<isize, Moved>>,
}

static STATE: Mutex<State> = Mutex::new(State { strip: None, moved: None });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The most a maximized or snapped window's invisible border hangs over the
/// edge, at 100 % scale.
const MAX_BORDER: i32 = 16;
/// An app that puts itself back at once wins after this many tries.
const TRIES: u32 = 5;
const AT_ONCE: Duration = Duration::from_millis(400);
/// A window that would be left narrower than this keeps its place.
const MIN_LEFT_OVER: i32 = 120;

/// The new left side for a window that sits on the panel's edge, keeping its
/// invisible border; None when it isn't there.
fn beside(left: i32, right: i32, strip: Strip, max_border: i32) -> Option<i32> {
    let border = strip.edge - left;
    let to = strip.edge + strip.width - border;
    ((0..=max_border).contains(&border) && right - to >= MIN_LEFT_OVER).then_some(to)
}

/// Whether the visible `frame` of a window that isn't maximized was snapped to
/// the panel's edge: it starts there and touches the top or the bottom of the
/// work area. A window merely dragged over the panel is left alone.
fn is_snapped(frame: Rect, work: Rect, edge: i32) -> bool {
    let near = |a: i32, b: i32| (a - b).abs() <= 2;
    near(frame.0, edge) && (near(frame.1, work.1) || near(frame.3, work.3))
}

/// Snapping fills the room beside windows that are snapped already, and the
/// panel's strip looks like such room once a window was moved off it. True for
/// a visible `frame` that was squeezed in there: it ends neither where a snap
/// layout has a line, nor at the side of another snapped window.
fn fills_our_gap(frame: Rect, work: Rect, snapped: &[Rect], strip: Strip) -> bool {
    let near = |a: i32, b: i32| (a - b).abs() <= 2;
    let overlaps = |r: &Rect| r.1 < frame.3 && frame.1 < r.3;
    let end = strip.edge + strip.width;
    let width = work.2 - work.0;
    snapped.iter().any(|r| near(r.0, end) && overlaps(r))
        && frame.2 < work.0 + width / 2
        && ![(1, 4), (1, 3)].iter().any(|(a, b)| near(frame.2, work.0 + width * a / b))
        && !snapped.iter().any(|r| overlaps(r) && (near(frame.2, r.2) || (near(frame.2, r.0) && !near(r.0, end))))
}

/// How many times in a row a window has now been moved; None when to give up.
fn tries(last: Option<Moved>, now: Instant) -> Option<u32> {
    match last {
        Some(m) if now.duration_since(m.at) < AT_ONCE => (m.times < TRIES).then_some(m.times + 1),
        _ => Some(1),
    }
}

/// The strip windows have to keep free, or None when there is none or the
/// shell reserves it. Windows move at once when it goes, soon when it changes.
pub fn set(strip: Option<Strip>) {
    let mut st = state();
    if st.strip == strip {
        return;
    }
    // Back to where they were; the new strip then finds them there.
    for (h, m) in st.moved.take().unwrap_or_default() {
        win::put_back(h, m);
    }
    st.strip = strip;
    drop(st);
    win::wake();
}

#[cfg(windows)]
pub use win::{check, spawn};

#[cfg(windows)]
mod win {
    use super::*;
    use crate::shell::dock;
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint, MonitorFromWindow};
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
        EnumWindows, GUI_INMOVESIZE, GUITHREADINFO, GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow, GetGUIThreadInfo,
        GetMessageW, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
        IsWindowArranged, IsWindowVisible, IsZoomed, KillTimer, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SetTimer, SetWindowPos,
        WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_TIMER, WS_CHILD, WS_EX_TOOLWINDOW, WS_THICKFRAME,
    };
    use windows::core::BOOL;

    /// Lets a window finish what it is doing (going fullscreen takes several
    /// steps) before looking where it ended up.
    const SETTLE_MS: u32 = 40;
    const WM_APP_STRIP: u32 = WM_APP + 0x42;

    static THREAD: AtomicU32 = AtomicU32::new(0);
    /// The (thread, process) pairs whose windows are followed, latest last.
    static FOLLOWED: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
    /// Several, because a window that opens without getting the focus is
    /// reported as being in front right then, and not when it really is.
    const FOLLOW: usize = 8;

    thread_local! {
        /// Foreground and un-minimize hooks, while there is a strip to keep free.
        static HOOKS: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };
        /// Moves of the followed windows, in the order of `FOLLOWED`. Only
        /// theirs, since every mouse movement is reported as one too.
        static MOVES: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };
        static WAITING: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
        static TIMER: Cell<usize> = const { Cell::new(0) };
        /// The next look goes over every window.
        static ALL: Cell<bool> = const { Cell::new(false) };
    }

    pub fn wake() {
        let id = THREAD.load(Ordering::SeqCst);
        if id != 0 {
            unsafe {
                let _ = PostThreadMessageW(id, WM_APP_STRIP, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// From the watchdog: a change of the window in front that went unnoticed.
    pub fn check() {
        let front = front();
        if front.0 != 0 && state().strip.is_some() && !followed().contains(&front) {
            wake();
        }
    }

    pub fn spawn() {
        std::thread::spawn(|| unsafe {
            let mut msg = MSG::default();
            // Makes the message queue, so `wake` has somewhere to post to.
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
            strip_changed();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                match msg.message {
                    WM_APP_STRIP => strip_changed(),
                    WM_TIMER if msg.hwnd.is_invalid() => look(),
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        });
    }

    fn strip_changed() {
        let active = state().strip.is_some();
        HOOKS.with_borrow_mut(|hooks| {
            if active && hooks.is_empty() {
                for e in [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND] {
                    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                    hooks.push(unsafe { SetWinEventHook(e, e, None, Some(on_event), 0, 0, flags) });
                }
            } else if !active {
                hooks.drain(..).for_each(unhook);
            }
        });
        if active {
            follow(front());
            ALL.set(true);
            settle(SETTLE_MS);
        } else {
            followed().clear();
            MOVES.take().into_iter().for_each(unhook);
        }
    }

    /// Thread and process of the window in front, unless it's ours.
    fn front() -> (u32, u32) {
        unsafe {
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
            if pid == GetCurrentProcessId() { (0, 0) } else { (tid, pid) }
        }
    }

    fn followed() -> MutexGuard<'static, Vec<(u32, u32)>> {
        FOLLOWED.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unhook(h: HWINEVENTHOOK) {
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }

    fn follow((tid, pid): (u32, u32)) {
        if tid == 0 {
            return;
        }
        MOVES.with_borrow_mut(|moves| {
            let mut list = followed();
            let hook = if let Some(i) = list.iter().position(|&x| x == (tid, pid)) {
                list.remove(i);
                moves.remove(i)
            } else {
                let e = EVENT_OBJECT_LOCATIONCHANGE;
                unsafe { SetWinEventHook(e, e, None, Some(on_event), pid, tid, WINEVENT_OUTOFCONTEXT) }
            };
            // Not hooked (a thread just starting up): the watchdog tries again.
            if hook.is_invalid() {
                return;
            }
            list.push((tid, pid));
            moves.push(hook);
            if list.len() > FOLLOW {
                list.remove(0);
                unhook(moves.remove(0));
            }
        });
    }

    unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, child: i32, _: u32, _: u32) {
        if object != OBJID_WINDOW.0 || child != 0 || h.is_invalid() {
            return;
        }
        if event == EVENT_OBJECT_LOCATIONCHANGE {
            // Controls inside a window move all the time.
            if unsafe { GetWindowLongPtrW(h, GWL_STYLE) } & WS_CHILD.0 as isize != 0 {
                return;
            }
            WAITING.with_borrow_mut(|w| {
                if !w.contains(&(h.0 as isize)) {
                    w.push(h.0 as isize);
                }
            });
        } else {
            let mut pid = 0;
            let tid = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            follow((tid, pid));
            ALL.set(true);
        }
        settle(SETTLE_MS);
    }

    fn settle(ms: u32) {
        if TIMER.get() == 0 {
            TIMER.set(unsafe { SetTimer(None, 0, ms, None) });
        }
    }

    fn look() {
        unsafe {
            let _ = KillTimer(None, TIMER.replace(0));
            let waiting = WAITING.take();
            if being_dragged() {
                WAITING.set(waiting);
                settle(SETTLE_MS * 5);
                return;
            }
            let mut st = state();
            if ALL.replace(false) {
                let _ = EnumWindows(Some(each), LPARAM(&mut *st as *mut State as isize));
            } else {
                for h in waiting {
                    fit(HWND(h as *mut _), &mut st);
                }
            }
        }
    }

    unsafe extern "system" fn each(h: HWND, st: LPARAM) -> BOOL {
        fit(h, unsafe { &mut *(st.0 as *mut State) });
        true.into()
    }

    /// The window in front is being moved or sized by hand.
    fn being_dragged() -> bool {
        let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let tid = front().0;
        tid != 0 && unsafe { GetGUIThreadInfo(tid, &mut info) }.is_ok() && info.flags.contains(GUI_INMOVESIZE)
    }

    fn rect_of(h: HWND) -> Option<Rect> {
        let mut r = RECT::default();
        unsafe { GetWindowRect(h, &mut r) }.ok()?;
        Some((r.left, r.top, r.right, r.bottom))
    }

    /// Nothing here waits for the window's own app.
    fn fit(h: HWND, st: &mut State) {
        let Some(strip) = st.strip else { return };
        unsafe {
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return;
            }
            let zoomed = IsZoomed(h).as_bool();
            let style = GetWindowLongPtrW(h, GWL_STYLE);
            if !zoomed && style & WS_THICKFRAME.0 as isize == 0 {
                return;
            }
            let Some(r) = rect_of(h) else { return };
            let (mon, work, scale) = dock::primary_rects();
            let max_border = (MAX_BORDER as f64 * scale).round() as i32;
            let key = h.0 as isize;
            let border = strip.edge - r.0;
            if (0..=max_border).contains(&(border + strip.width)) && !st.moved.iter().flatten().any(|(&k, _)| k == key) {
                // Beside the panel already: moved there before a restart.
                let ours = zoomed || (IsWindowArranged(h).as_bool() && frame_of(h).is_some_and(|f| f.0 == strip.edge + strip.width));
                if ours {
                    let m = Moved { from: r.0 - strip.width, to: r.0, at: Instant::now(), times: 0 };
                    st.moved.get_or_insert_default().insert(key, m);
                }
            }
            if !(0..=max_border).contains(&border) {
                return;
            }
            // Only windows on the panel's edge get this far.
            let primary = MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY);
            if MonitorFromWindow(h, MONITOR_DEFAULTTONULL) != primary
                || GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize != 0
                || dock::is_fullscreen_window(h, r, mon)
                || IsHungAppWindow(h).as_bool()
            {
                return;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            if pid == GetCurrentProcessId() || cloaked != 0 {
                return;
            }
            let mut right = r.2;
            if !zoomed {
                let frame = frame_of(h).unwrap_or(r);
                if !is_snapped(frame, work, strip.edge) {
                    return;
                }
                if IsWindowArranged(h).as_bool() && fills_our_gap(frame, work, &snapped_besides(h), strip) {
                    // The half it gets when there is no room to fill.
                    right = (work.0 + work.2) / 2 + border;
                }
            }
            let Some(to) = beside(r.0, right, strip, max_border) else { return };
            let moved = st.moved.get_or_insert_default();
            let now = Instant::now();
            let Some(times) = tries(moved.get(&key).copied(), now) else { return };
            // Fails for windows of apps running as administrator.
            if place(h, (r.0, r.1, right, r.3), to) {
                if moved.len() > 200 {
                    moved.retain(|&k, m| rect_of(HWND(k as *mut _)).is_some_and(|r| r.0 == m.to));
                }
                moved.insert(key, Moved { from: r.0, to, at: now, times });
            }
        }
    }

    /// Where the other windows are that Windows has snapped.
    fn snapped_besides(h: HWND) -> Vec<Rect> {
        unsafe extern "system" fn each(o: HWND, found: LPARAM) -> BOOL {
            let found = unsafe { &mut *(found.0 as *mut (HWND, Vec<Rect>)) };
            let snapped = unsafe { IsWindowVisible(o).as_bool() && !IsIconic(o).as_bool() && IsWindowArranged(o).as_bool() };
            if o != found.0 && snapped {
                found.1.extend(frame_of(o));
            }
            true.into()
        }
        let mut found = (h, Vec::new());
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut (HWND, Vec<Rect>) as isize));
        }
        found.1
    }

    /// What is seen of a window, without its invisible border.
    fn frame_of(h: HWND) -> Option<Rect> {
        let mut f = RECT::default();
        let size = std::mem::size_of::<RECT>() as u32;
        unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut RECT as *mut _, size) }.ok()?;
        Some((f.left, f.top, f.right, f.bottom))
    }

    fn place(h: HWND, r: Rect, left: i32) -> bool {
        let flags = SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        unsafe { SetWindowPos(h, None, left, r.1, r.2 - left, r.3 - r.1, flags) }.is_ok()
    }

    /// Unless it has been moved since.
    pub fn put_back(raw: isize, m: Moved) {
        let h = HWND(raw as *mut _);
        if let Some(r) = rect_of(h)
            && r.0 == m.to
            && !unsafe { IsIconic(h) }.as_bool()
        {
            place(h, r, m.from);
        }
    }
}

#[cfg(not(windows))]
mod win {
    pub fn wake() {}
    pub fn put_back(_: isize, _: super::Moved) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAB: Strip = Strip { edge: 0, width: 42 };

    #[test]
    fn windows_on_the_edge_start_beside_the_panel() {
        // Maximized and snapped windows hang over by their invisible border.
        assert_eq!(beside(-11, 7691, TAB, 24), Some(31));
        assert_eq!(beside(-9, 1929, TAB, 24), Some(33));
        assert_eq!(beside(0, 7680, TAB, 24), Some(42));
        // Behind a bar on the left.
        assert_eq!(beside(72, 7680, Strip { edge: 72, width: 540 }, 24), Some(612));
        // Already moved, elsewhere, minimized off-screen, too narrow to give way.
        assert_eq!(beside(31, 7691, TAB, 24), None);
        assert_eq!(beside(1911, 5769, TAB, 24), None);
        assert_eq!(beside(-32000, -31473, TAB, 24), None);
        assert_eq!(beside(0, 160, TAB, 24), None);
    }

    #[test]
    fn only_snapped_windows_count_besides_maximized_ones() {
        let work = (0, 0, 7680, 2088);
        assert!(is_snapped((0, 0, 1920, 2088), work, 0), "left part");
        assert!(is_snapped((0, 0, 3840, 1044), work, 0), "top left");
        assert!(is_snapped((0, 1044, 3840, 2088), work, 0), "bottom left");
        assert!(!is_snapped((0, 300, 900, 1200), work, 0), "placed by hand");
        assert!(!is_snapped((20, 0, 1920, 2088), work, 0), "not on the edge");
    }

    #[test]
    fn the_strip_is_not_room_to_snap_into() {
        let work = (0, 0, 7680, 2088);
        let left = [(42, 0, 1920, 2088)];
        // Squeezed in beside a window moved off the strip, at its smallest size.
        assert!(fills_our_gap((0, 0, 180, 2088), work, &left, TAB));
        assert!(fills_our_gap((0, 0, 750, 1044), work, &left, TAB));
        // Snapped over that window, or to a line of a layout.
        assert!(!fills_our_gap((0, 0, 1920, 2088), work, &left, TAB));
        assert!(!fills_our_gap((0, 0, 2560, 2088), work, &left, TAB));
        assert!(!fills_our_gap((0, 0, 3840, 2088), work, &left, TAB));
        // Beside a window snapped elsewhere; above one; with none.
        assert!(!fills_our_gap((0, 0, 700, 2088), work, &[(700, 0, 7680, 2088)], TAB));
        assert!(!fills_our_gap((0, 0, 180, 1044), work, &[(42, 1044, 1920, 2088)], TAB));
        assert!(!fills_our_gap((0, 0, 180, 2088), work, &[], TAB));
    }

    #[test]
    fn an_app_that_insists_is_left_alone() {
        let t = Instant::now();
        let mut m = None;
        for i in 1..=TRIES {
            assert_eq!(tries(m, t), Some(i));
            m = Some(Moved { from: 0, to: 42, at: t, times: i });
        }
        assert_eq!(tries(m, t), None);
        assert_eq!(tries(m, t + AT_ONCE), Some(1), "a person snapping it again");
    }
}
