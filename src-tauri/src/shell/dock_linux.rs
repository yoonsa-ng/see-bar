//! The left edge on Linux, by way of X11 (XWayland in a Wayland session, see
//! `before_gtk`). `raw` is the `GtkApplicationWindow*`.
//!
//! The panel is a dock window whose struts tell the window manager to keep its
//! strip free. The window manager also keeps docks below fullscreen apps, so
//! nothing here looks for those. Docks don't get the keyboard from a click;
//! `take_focus` asks for it, as desktop panels with text fields do.
//!
//! `REGISTERED` means the window was placed as a dock. It can hold without a
//! strut: a strip in the middle of two monitors can't be reserved.
//!
//! Signal handlers only post `reapply`, so `DOCK` is never taken twice.

use super::*;
use gdkx11::x11::xlib;
use gtk::glib::translate::from_glib_none;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::time::{Duration, Instant};

/// Left, right, top, bottom, then where each begins and ends along its edge.
type Strut = [std::ffi::c_ulong; 12];

/// Until the window manager has surely moved the work area after a change.
const SETTLE: Duration = Duration::from_millis(1500);

#[derive(Default)]
struct Strip {
    strut: Option<Strut>,
    /// When `strut` last changed.
    changed: Option<Instant>,
    /// When `apply` last ran.
    applied: Option<Instant>,
    /// Width of another bar at the left edge, such as Ubuntu's dock.
    bar: i32,
    on_top: Option<bool>,
}

thread_local! {
    // The GTK main thread's.
    static STRIP: RefCell<Strip> = RefCell::default();
}

/// Has GTK use X11 where there is an X display, also inside Wayland sessions:
/// only X11 lets a window choose its place and reserve a strip. Other systems
/// are still tried after it. Call it first thing, before other threads and GTK.
pub fn before_gtk() {
    let has_x = std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty());
    if has_x && std::env::var_os("GDK_BACKEND").is_none() {
        // SAFETY: single-threaded here. An environment variable rather than
        // `gdk_set_allowed_backends`, because the web view's own processes
        // have to make the same choice.
        unsafe { std::env::set_var("GDK_BACKEND", "x11,*") };
    }
}

/// The panel's window; `None` off the main thread, where GTK may not be used.
fn window(raw: isize) -> Option<gtk::ApplicationWindow> {
    if raw == 0 || !gtk::is_initialized_main_thread() {
        return None;
    }
    // SAFETY: `native` leaked a reference, so the window outlives this.
    Some(unsafe { from_glib_none(raw as *mut gtk::ffi::GtkApplicationWindow) })
}

fn is_x11(w: &gtk::ApplicationWindow) -> bool {
    WidgetExt::display(w).is::<gdkx11::X11Display>()
}

pub fn install(raw: isize) {
    watch_locks();
    let Some(w) = window(raw) else { return };

    // GTK sizes a fixed-size window by its content, so it would grow with the
    // page and never fold. Size hints (`set_size`) fix the size instead. Tao
    // turns this off again once the window first shows.
    w.set_resizable(true);
    w.connect_resizable_notify(|w| {
        if !w.is_resizable() {
            w.set_resizable(true);
        }
    });
    // Appearing at login must not take the keyboard from anyone.
    w.set_focus_on_map(false);

    let press = gtk::GestureMultiPress::new(&w);
    press.set_button(0);
    press.set_propagation_phase(gtk::PropagationPhase::Capture);
    let panel = w.downgrade();
    press.connect_pressed(move |_, _, _, _| {
        if let Some(w) = panel.upgrade() {
            take_focus(&w);
        }
    });
    // Widgets don't keep their gestures alive; the panel lives as long as the app.
    std::mem::forget(press);

    // Bars move a moment after the monitors do.
    let moved = move || {
        post_reapply(raw, true);
        glib::timeout_add_once(SETTLE, move || post_reapply(raw, true));
    };
    w.connect_scale_factor_notify(move |_| moved());
    if let Some(screen) = WidgetExt::screen(&w) {
        screen.connect_monitors_changed(move |_| moved());
        screen.connect_size_changed(move |_| moved());
    }
}

pub fn post_reapply(raw: isize, force: bool) {
    if raw != 0 {
        glib::idle_add_once(move || super::reapply(force));
    }
}

pub fn apply(d: &mut Dock, force: bool) {
    let Some(w) = window(d.hwnd) else { return post_reapply(d.hwnd, force) };
    let on_top = d.cfg.topmost || d.hover;
    let width = d.window_logical() as i32;

    if !d.cfg.enabled || !is_x11(&w) {
        // --no-dock, or plain Wayland: a floating window that keeps its place.
        let room = monitor(&w).map_or(i32::MAX, |m| m.workarea().height());
        set_size(&w, width, w.size().1.min(room));
        w.set_keep_above(on_top);
        return;
    }
    if !d.visible {
        return;
    }
    if w.type_hint() != gdk::WindowTypeHint::Dock {
        w.set_type_hint(gdk::WindowTypeHint::Dock);
        // Docks have no title bar whatever this says, and it keeps Tauri from
        // using the outer 5 px as its own resize handles.
        w.set_decorated(true);
        w.set_skip_taskbar_hint(true);
        w.set_skip_pager_hint(true);
        w.stick();
    }
    if w.window().is_none() {
        w.realize();
    }
    let Some(p) = wanted(d, &w) else { return };
    set_strut(&w, p.strut);
    set_size(&w, p.width, p.height);
    w.move_(p.x, p.y);
    let before = STRIP.with_borrow_mut(|s| {
        s.applied = Some(Instant::now());
        s.on_top.replace(on_top)
    });
    if before != Some(on_top) {
        // A dock is above other windows as it is, and below fullscreen apps.
        // "Above" would lift it over those too (seen on Xfce), so only
        // "below" is ever asked for.
        w.set_keep_above(false);
        w.set_keep_below(!on_top);
    }
    REGISTERED.store(true, Ordering::SeqCst);
}

pub fn remove(raw: isize) {
    // The panic hook, on any thread and maybe within GTK. The strip goes with
    // the window when the process ends.
    if std::thread::panicking() {
        return;
    }
    let Some(w) = window(raw) else {
        if raw != 0 {
            glib::idle_add_once(move || remove(raw));
        }
        return;
    };
    if REGISTERED.swap(false, Ordering::SeqCst) {
        set_strut(&w, None);
    }
}

/// Only a question on Windows, where the shell may be another than Explorer.
pub fn explorer_reports() -> bool {
    true
}

/// Whether window and strut are as `apply` would leave them. Not whether the
/// window manager honours them: asking again wouldn't change its mind.
pub fn reservation_holds(d: &Dock) -> bool {
    let Some(w) = window(d.hwnd) else { return true };
    // A new size takes a moment to arrive.
    let busy = STRIP.with_borrow(|s| s.applied.is_some_and(|t| t.elapsed() < SETTLE));
    if busy || !is_x11(&w) || !w.is_visible() {
        return true;
    }
    let Some(p) = wanted(d, &w) else { return true };
    let at = w.window().map_or((p.x, p.y), |g| g.root_origin());
    REGISTERED.load(Ordering::SeqCst)
        && (at, w.size()) == ((p.x, p.y), (p.width, p.height))
        && STRIP.with_borrow(|s| s.strut == p.strut)
}

/// The window manager puts fullscreen apps above docks; see `apply`.
pub fn fullscreen_in_front() -> bool {
    false
}

fn monitor(w: &gtk::ApplicationWindow) -> Option<gdk::Monitor> {
    let display = WidgetExt::display(w);
    display.primary_monitor().or_else(|| display.monitor(0))
}

/// Where the panel belongs now; `None` while there is no monitor at all.
fn wanted(d: &Dock, w: &gtk::ApplicationWindow) -> Option<Place> {
    let main = monitor(w)?;
    let display = WidgetExt::display(w);
    let all: Vec<Rect> =
        (0..display.n_monitors()).filter_map(|i| display.monitor(i)).map(|m| rect(&m.geometry())).collect();
    let (mon, work) = (rect(&main.geometry()), rect(&main.workarea()));
    let bar = STRIP.with_borrow_mut(|s| {
        // The work area shows another bar only while our own strip isn't in it.
        if s.strut.is_none() && s.changed.is_none_or(|t| t.elapsed() > SETTLE) {
            s.bar = side_bar(mon, work);
        }
        s.bar
    });
    Some(place(mon, work, &all, bar, d.reserved_logical() as i32, d.window_logical() as i32, main.scale_factor()))
}

fn rect(r: &gdk::Rectangle) -> Rect {
    (r.x(), r.y(), r.x() + r.width(), r.y() + r.height())
}

/// Position and size in GTK's units, the strut in the screen's own pixels.
#[derive(Debug, PartialEq)]
struct Place {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    strut: Option<Strut>,
}

/// Width of a bar that others keep at the monitor's left edge. Anything wider
/// than a quarter of the monitor isn't one.
fn side_bar(mon: Rect, work: Rect) -> i32 {
    let inset = work.0 - mon.0;
    if (0..=(mon.2 - mon.0) / 4).contains(&inset) { inset } else { 0 }
}

/// Right of `bar`, and as high as the work area, so between the bars at the
/// top and bottom. Struts count from the edge of the whole screen, so with a
/// monitor to the left the strip would lie across that one: then there is none.
fn place(mon: Rect, work: Rect, all: &[Rect], bar: i32, reserve: i32, width: i32, scale: i32) -> Place {
    let (mut top, mut bottom) = (work.1.max(mon.1), work.3.min(mon.3));
    if bottom - top < (mon.3 - mon.1) / 2 {
        // Not a believable work area.
        (top, bottom) = (mon.1, mon.3);
    }
    let x = mon.0 + bar;
    let crosses = all.iter().any(|m| m.0 < mon.0 && m.1 < bottom && m.3 > top);
    let strut = (!crosses).then(|| {
        let px = |v: i32| (v.max(0) * scale) as std::ffi::c_ulong;
        let mut s = Strut::default();
        (s[0], s[4], s[5]) = (px(x + reserve), px(top), px(bottom).saturating_sub(1));
        s
    });
    Place { x, y: top, width, height: bottom - top, strut }
}

/// The same least and greatest size: people can't resize the window, we can.
fn set_size(w: &gtk::ApplicationWindow, width: i32, height: i32) {
    let g = gdk::Geometry::new(width, height, width, height, 0, 0, 0, 0, 0.0, 0.0, gdk::Gravity::NorthWest);
    w.set_geometry_hints(gtk::Widget::NONE, Some(&g), gdk::WindowHints::MIN_SIZE | gdk::WindowHints::MAX_SIZE);
    w.resize(width, height);
}

fn set_strut(w: &gtk::ApplicationWindow, strut: Option<Strut>) {
    let Some(g) = w.window() else { return };
    let changed = STRIP.with_borrow_mut(|s| {
        let changed = s.strut != strut;
        if changed {
            s.strut = strut;
            s.changed = Some(Instant::now());
        }
        changed
    });
    if !changed {
        return;
    }
    let (partial, whole) = (gdk::Atom::intern("_NET_WM_STRUT_PARTIAL"), gdk::Atom::intern("_NET_WM_STRUT"));
    let Some(s) = strut else {
        gdk::property_delete(&g, &partial);
        gdk::property_delete(&g, &whole);
        return;
    };
    let set = |name: &gdk::Atom, values: &[std::ffi::c_ulong]| {
        let cardinal = gdk::Atom::intern("CARDINAL");
        gdk::property_change(&g, name, &cardinal, 32, gdk::PropMode::Replace, gdk::ChangeData::ULongs(values));
    };
    set(&partial, &s);
    // For window managers that don't know the first one, which wins elsewhere.
    set(&whole, &s[..4]);
}

/// Gives a clicked panel the keyboard. The request counts as coming from a
/// pager (2), because some window managers turn down docks that ask as an app.
fn take_focus(w: &gtk::ApplicationWindow) {
    if w.is_active() {
        return;
    }
    let Some(g) = w.window() else { return };
    let time = gtk::current_event_time();
    let name = gdk::Atom::intern("_NET_ACTIVE_WINDOW");
    let display = WidgetExt::display(w);
    let (Some(xd), Some(xw), Ok(screen)) =
        (display.downcast_ref::<gdkx11::X11Display>(), g.downcast_ref::<gdkx11::X11Window>(), g.screen().downcast::<gdkx11::X11Screen>())
    else {
        return; // Wayland gives the clicked window the keyboard itself.
    };
    if !screen.supports_net_wm_hint(&name) {
        return g.focus(time);
    }
    // SAFETY: GDK's own open display, on its thread.
    unsafe {
        let dpy = xd.xdisplay();
        let mut data = xlib::ClientMessageData::new();
        data.set_long(0, 2);
        data.set_long(1, time.into());
        let mut ev = xlib::XEvent {
            client_message: xlib::XClientMessageEvent {
                type_: xlib::ClientMessage,
                serial: 0,
                send_event: xlib::True,
                display: dpy,
                window: xw.xid(),
                message_type: gdkx11::x11_get_xatom_by_name_for_display(xd, "_NET_ACTIVE_WINDOW"),
                format: 32,
                data,
            },
        };
        let to = xlib::SubstructureRedirectMask | xlib::SubstructureNotifyMask;
        xlib::XSendEvent(dpy, xlib::XDefaultRootWindow(dpy), xlib::False, to, &mut ev);
        xlib::XFlush(dpy);
    }
}

/// Locks the vault with the screen and before sleep. Any of the services may
/// be missing, or come and go, so each bus is tried again every minute.
fn watch_locks() {
    let again = Duration::from_secs(60);
    tauri::async_runtime::spawn(async move {
        loop {
            let _ = locks::system().await;
            tokio::time::sleep(again).await;
        }
    });
    tauri::async_runtime::spawn(async move {
        loop {
            let _ = locks::desktop().await;
            tokio::time::sleep(again).await;
        }
    });
}

mod locks {
    use futures_util::StreamExt;
    use std::collections::HashMap;
    use std::time::Duration;
    use zbus::message::Type;
    use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedValue, Value};
    use zbus::{Connection, MatchRule, Message, MessageStream, Result};

    const LOGIN: &str = "org.freedesktop.login1";
    const MANAGER: &str = "org.freedesktop.login1.Manager";
    const SESSION: &str = "org.freedesktop.login1.Session";

    /// systemd's login service: "lock this session", "this session is locked"
    /// and "going to sleep". Returns when the bus is lost.
    pub async fn system() -> Result<()> {
        let bus = crate::hello::system_bus().await?;
        let from = |interface: &'static str, member: &'static str| {
            MatchRule::builder().msg_type(Type::Signal).sender(LOGIN)?.interface(interface)?.member(member)
        };
        let listen = |rule: MatchRule<'static>| MessageStream::for_match_rule(rule, &bus, None);
        let mut sleep = listen(from(MANAGER, "PrepareForSleep")?.build()).await?;
        let mut lock = listen(from(SESSION, "Lock")?.build()).await?;
        let changed = from("org.freedesktop.DBus.Properties", "PropertiesChanged")?.arg(0, SESSION)?;
        let mut changed = listen(changed.build()).await?;
        // Sleep waits for whoever holds this, at most a few seconds.
        let mut hold = delay_sleep(&bus).await;
        loop {
            tokio::select! {
                m = sleep.next() => {
                    let Some(m) = m else { return Ok(()) };
                    if says_yes(&m?) {
                        crate::session::lock("sleep");
                        drop(hold.take());
                    } else {
                        hold = delay_sleep(&bus).await;
                    }
                }
                m = lock.next() => {
                    let Some(m) = m else { return Ok(()) };
                    if is_ours(&bus, &m?).await {
                        crate::session::lock("session-locked");
                    }
                }
                m = changed.next() => {
                    let Some(m) = m else { return Ok(()) };
                    let m = m?;
                    if says_locked(&m) && is_ours(&bus, &m).await {
                        crate::session::lock("session-locked");
                    }
                }
            }
        }
    }

    /// The desktop's screen saver: GNOME, KDE, Xfce, Cinnamon and MATE all send
    /// `ActiveChanged`, each under its own name. Returns when the bus is lost.
    pub async fn desktop() -> Result<()> {
        let bus = Connection::session().await?;
        let rule = MatchRule::builder().msg_type(Type::Signal).member("ActiveChanged")?.build();
        let mut active = MessageStream::for_match_rule(rule, &bus, None).await?;
        while let Some(m) = active.next().await {
            let m = m?;
            if is_screen_saver(&m) && says_yes(&m) {
                crate::session::lock("screen-locked");
            }
        }
        Ok(())
    }

    /// `None` on failure, and soon: a login service that hangs mustn't keep the
    /// vault open.
    async fn ask_login<B>(bus: &Connection, method: &str, body: &B) -> Option<Message>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let call = bus.call_method(Some(LOGIN), "/org/freedesktop/login1", Some(MANAGER), method, body);
        tokio::time::timeout(Duration::from_secs(2), call).await.ok()?.ok()
    }

    async fn delay_sleep(bus: &Connection) -> Option<OwnedFd> {
        let ask = ("sleep", "See Bar", "Locks the API keys first", "delay");
        ask_login(bus, "Inhibit", &ask).await?.body().deserialize().ok()
    }

    /// Whether a login session is this person's: others may lock theirs. When
    /// in doubt it is.
    async fn is_ours(bus: &Connection, m: &Message) -> bool {
        type Session = (String, u32, String, String, OwnedObjectPath);
        let reply = ask_login(bus, "ListSessions", &()).await;
        let all: Vec<Session> = reply.and_then(|r| r.body().deserialize().ok()).unwrap_or_default();
        let header = m.header();
        let path = header.path().map(|p| p.as_str());
        let me = unsafe { libc::getuid() };
        all.iter().find(|s| Some(s.4.as_str()) == path).is_none_or(|s| s.1 == me)
    }

    pub(super) fn is_screen_saver(m: &Message) -> bool {
        m.header().interface().is_some_and(|i| i.as_str().ends_with(".ScreenSaver"))
    }

    pub(super) fn says_yes(m: &Message) -> bool {
        m.body().deserialize::<bool>().unwrap_or(false)
    }

    /// A `PropertiesChanged` that sets `LockedHint`.
    pub(super) fn says_locked(m: &Message) -> bool {
        type Changed = (String, HashMap<String, OwnedValue>, Vec<String>);
        let body = m.body();
        let Ok((_, now, _)) = body.deserialize::<Changed>() else { return false };
        now.get("LockedHint").is_some_and(|v| matches!(**v, Value::Bool(true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use zbus::zvariant::Value;

    const FHD: Rect = (0, 0, 1920, 1080);

    fn strut(left: u64, top: u64, bottom: u64) -> Option<Strut> {
        Some([left as _, 0, 0, 0, top as _, bottom as _, 0, 0, 0, 0, 0, 0])
    }

    #[test]
    fn sits_between_the_bars() {
        let p = place(FHD, (0, 32, 1920, 1040), &[FHD], 0, 360, 360, 1);
        assert_eq!(p, Place { x: 0, y: 32, width: 360, height: 1008, strut: strut(360, 32, 1039) });
        // Folded, and open over other windows: only the tab is reserved.
        let p = place(FHD, FHD, &[FHD], 0, 28, 360, 1);
        assert_eq!((p.width, p.strut), (360, strut(28, 0, 1079)));
    }

    #[test]
    fn struts_are_in_screen_pixels() {
        let p = place(FHD, (0, 32, 1920, 1080), &[FHD], 0, 360, 360, 2);
        assert_eq!((p.x, p.y, p.width, p.height), (0, 32, 360, 1048));
        assert_eq!(p.strut, strut(720, 64, 2159));
    }

    #[test]
    fn stands_beside_another_bar() {
        assert_eq!(side_bar(FHD, (66, 27, 1920, 1080)), 66);
        assert_eq!(side_bar(FHD, FHD), 0);
        assert_eq!(side_bar(FHD, (1000, 0, 1920, 1080)), 0, "no bar is that wide");
        let p = place(FHD, (66, 27, 1920, 1080), &[FHD], 66, 360, 360, 1);
        assert_eq!((p.x, p.strut), (66, strut(426, 27, 1079)));
    }

    #[test]
    fn never_reserves_across_another_monitor() {
        let main = (1920, 0, 3840, 1080);
        let p = place(main, main, &[FHD, main], 0, 360, 360, 1);
        assert_eq!((p.x, p.strut), (1920, None));
        // One to the right, one below, and a mirrored one don't matter.
        for other in [(1920, 0, 3840, 1080), (0, 1080, 1920, 2160), FHD] {
            assert_eq!(place(FHD, FHD, &[FHD, other], 0, 360, 360, 1).strut, strut(360, 0, 1079));
        }
        // Left of it, but higher up: the strip passes underneath.
        let main = (1920, 1080, 3840, 2160);
        assert_eq!(place(main, main, &[FHD, main], 0, 360, 360, 1).strut, strut(2280, 1080, 2159));
    }

    #[test]
    fn a_nonsense_work_area_is_ignored() {
        for work in [(0, 0, 0, 0), (0, 900, 1920, 1000), (5000, 5000, 6000, 6000)] {
            let p = place(FHD, work, &[FHD], 0, 360, 360, 1);
            assert_eq!((p.y, p.height), (0, 1080), "{work:?}");
        }
    }

    fn signal<B: serde::Serialize + zbus::zvariant::DynamicType>(interface: &str, body: &B) -> zbus::Message {
        zbus::Message::signal("/a", interface, "ActiveChanged").unwrap().build(body).unwrap()
    }

    #[test]
    fn reads_the_lock_signals() {
        let m = signal("org.gnome.ScreenSaver", &(true,));
        assert!(locks::is_screen_saver(&m) && locks::says_yes(&m));
        assert!(!locks::says_yes(&signal("org.gnome.ScreenSaver", &(false,))));
        assert!(!locks::is_screen_saver(&signal("org.example.Player", &(true,))));

        let changed = |name: &str, to: bool| {
            let now = HashMap::from([(name, Value::Bool(to))]);
            signal("org.freedesktop.DBus.Properties", &("org.freedesktop.login1.Session", now, Vec::<&str>::new()))
        };
        assert!(locks::says_locked(&changed("LockedHint", true)));
        assert!(!locks::says_locked(&changed("LockedHint", false)));
        assert!(!locks::says_locked(&changed("IdleHint", true)));
    }
}
