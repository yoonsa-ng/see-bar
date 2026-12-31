//! Placing the panel at the left edge (mac). `raw` is the `NSWindow*`.
//!
//! macOS lets no app reserve screen space, so the panel floats over other
//! windows instead of moving them aside. `REGISTERED` means "the panel was put
//! in its place": when something else moves it, `check` puts it back at once,
//! but gets slower if that keeps happening, so it never fights another window
//! tool every 2 s.

use super::*;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDidChangeScreenParametersNotification, NSEvent,
    NSFloatingWindowLevel, NSNormalWindowLevel, NSScreen, NSTrackingArea, NSTrackingAreaOptions, NSWindow,
    NSWindowCollectionBehavior, NSWindowLevel, NSWorkspace, NSWorkspaceSessionDidResignActiveNotification,
    NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSNotificationSuspensionBehavior, NSObject,
    NSObjectProtocol, NSPoint, NSRect, NSSize, ns_string,
};
use std::sync::OnceLock;

/// Told when the pointer enters (`true`) or leaves the panel. The page only
/// hears about the pointer while the panel has the keyboard, so without this
/// the folded tab wouldn't open from another app.
pub static ON_POINTER: OnceLock<Box<dyn Fn(bool) + Send + Sync>> = OnceLock::new();

fn pointer(inside: bool) {
    if let Some(f) = ON_POINTER.get() {
        f(inside);
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SeeBarDockObserver"]
    struct Observer;

    impl Observer {
        /// The Mac is locked, asleep or someone else's: so is the vault.
        #[unsafe(method(lockVault:))]
        fn lock_vault(&self, n: &NSNotification) {
            crate::session::lock(&n.name().to_string());
        }

        #[unsafe(method(screensChanged:))]
        fn screens_changed(&self, _: &NSNotification) {
            post_reapply(hwnd(), true);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            pointer(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            pointer(false);
        }
    }

    unsafe impl NSObjectProtocol for Observer {}
);

/// On every Space, still while they slide past, and never the target of
/// Cmd-`. Left out on purpose: `FullScreenAuxiliary`, which would put the
/// panel over fullscreen apps.
const SPACES: NSWindowCollectionBehavior = NSWindowCollectionBehavior::CanJoinAllSpaces
    .union(NSWindowCollectionBehavior::Stationary)
    .union(NSWindowCollectionBehavior::IgnoresCycle)
    .union(NSWindowCollectionBehavior::FullScreenNone);

fn window(raw: isize, _: MainThreadMarker) -> Option<&'static NSWindow> {
    // SAFETY: the panel's window lives as long as the app (closing hides it),
    // and the marker proves this is the thread that may touch it.
    unsafe { (raw as *const NSWindow).as_ref() }
}

pub fn install(raw: isize) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(w) = window(raw, mtm) else { return };
    // No Dock icon and no menu bar. Info.plist says so too, but tao overrules
    // it at launch, and unbundled runs have no Info.plist.
    let app = NSApplication::sharedApplication(mtm);
    if app.activationPolicy() != NSApplicationActivationPolicy::Accessory {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
    w.setCollectionBehavior(SPACES);
    // "Hide Others" is about app windows; the panel hides only from its own menu.
    w.setCanHide(false);

    let observer: Retained<Observer> = unsafe { msg_send![Observer::alloc(mtm), init] };
    unsafe { observe(&observer, w) };
    // Neither the notification centers nor the tracking area keep it alive.
    std::mem::forget(observer);
}

/// SAFETY: `o` must live for as long as the app.
unsafe fn observe(o: &Observer, w: &NSWindow) {
    let lock = sel!(lockVault:);
    unsafe {
        // "Immediately", because AppKit holds these back while another app is
        // in front, which is nearly always.
        let system = NSDistributedNotificationCenter::defaultCenter();
        for name in [ns_string!("com.apple.screenIsLocked"), ns_string!("com.apple.screensaver.didstart")] {
            system.addObserver_selector_name_object_suspensionBehavior(
                o,
                lock,
                Some(name),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
        }
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        for name in [NSWorkspaceWillSleepNotification, NSWorkspaceSessionDidResignActiveNotification] {
            workspace.addObserver_selector_name_object(o, lock, Some(name), None);
        }
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            o,
            sel!(screensChanged:),
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
        );
        if let Some(view) = w.contentView() {
            let area = NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO, // ignored: InVisibleRect follows the view's size
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(o),
                None,
            );
            view.addTrackingArea(&area);
        }
    }
}

/// The panel's place: the left edge of what the menu bar and the Dock leave
/// free. Cocoa measures from the bottom left, so starting at the free area's
/// own corner is right wherever the Dock is.
fn panel_frame(free: NSRect, width: f64) -> NSRect {
    NSRect::new(free.origin, NSSize::new(width, free.size.height))
}

/// Same place, give or take the part of a point a screen can't show.
fn same(a: NSRect, b: NSRect) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() < 1.0;
    near(a.origin.x, b.origin.x)
        && near(a.origin.y, b.origin.y)
        && near(a.size.width, b.size.width)
        && near(a.size.height, b.size.height)
}

fn level(d: &Dock) -> NSWindowLevel {
    if d.cfg.topmost || d.hover { NSFloatingWindowLevel } else { NSNormalWindowLevel }
}

/// Where the window should be now. `None` without a screen (all asleep or
/// unplugged): it stays put until one is back.
fn wanted(d: &Dock, w: &NSWindow, mtm: MainThreadMarker) -> Option<NSRect> {
    let width = f64::from(d.window_logical());
    if !d.cfg.enabled {
        // --no-dock: a floating window; keep its position and height.
        let now = w.frame();
        return Some(NSRect::new(NSPoint::new(now.origin.x, now.origin.y), NSSize::new(width, now.size.height)));
    }
    // The first screen is the one with the menu bar; `mainScreen` follows the
    // keyboard focus instead.
    NSScreen::screens(mtm).firstObject().map(|s| panel_frame(s.visibleFrame(), width))
}

/// Changes only what differs, and never brings the window up or takes the focus.
pub fn apply(d: &mut Dock, force: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        // A second launch shows the panel from a worker thread.
        return post_reapply(d.hwnd, force);
    };
    if d.cfg.enabled && !d.visible {
        return;
    }
    let Some(w) = window(d.hwnd, mtm) else { return };
    if w.level() != level(d) {
        w.setLevel(level(d));
    }
    if w.collectionBehavior() != SPACES {
        w.setCollectionBehavior(SPACES);
    }
    if let Some(to) = wanted(d, w, mtm) {
        if !same(w.frame(), to) {
            w.setFrame_display(to, true);
        }
        REGISTERED.store(d.cfg.enabled, Ordering::SeqCst);
    }
}

/// There is no strip to give back. Any thread, also in a panic: only a flag.
pub fn remove(_raw: isize) {
    REGISTERED.store(false, Ordering::SeqCst);
}

/// Later, on the main thread, once nobody holds the dock's lock.
pub fn post_reapply(raw: isize, force: bool) {
    if raw != 0 {
        DispatchQueue::main().exec_async(move || reapply(force));
    }
}

/// Only a question on Windows, where the shell may be another than Explorer.
pub fn explorer_reports() -> bool {
    true
}

/// The window is where and how it should be.
pub fn reservation_holds(d: &Dock) -> bool {
    let Some(mtm) = MainThreadMarker::new() else { return true };
    let Some(w) = window(d.hwnd, mtm) else { return true };
    REGISTERED.load(Ordering::SeqCst)
        && w.level() == level(d)
        && w.collectionBehavior() == SPACES
        && wanted(d, w, mtm).is_none_or(|to| same(w.frame(), to))
}

/// A fullscreen app has a Space of its own, where the panel doesn't go.
pub fn fullscreen_in_front() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    #[test]
    fn it_fills_the_free_height_at_the_left() {
        // A 1512 x 982 screen with a 38 pt menu bar on top. Dock along the
        // bottom (70 pt): the panel starts above it, y counting upwards.
        assert_eq!(panel_frame(rect(0.0, 70.0, 1512.0, 874.0), 360.0), rect(0.0, 70.0, 360.0, 874.0));
        // Dock on the left: beside it. Dock on the right or hidden: at the edge.
        assert_eq!(panel_frame(rect(64.0, 0.0, 1448.0, 944.0), 360.0), rect(64.0, 0.0, 360.0, 944.0));
        assert_eq!(panel_frame(rect(0.0, 0.0, 1448.0, 944.0), 28.0), rect(0.0, 0.0, 28.0, 944.0));
    }

    #[test]
    fn only_a_visible_difference_moves_it() {
        let a = rect(0.0, 70.0, 360.0, 874.0);
        assert!(same(a, rect(0.0, 70.5, 360.0, 873.5)), "half a point is rounding");
        assert!(!same(a, rect(1.0, 70.0, 360.0, 874.0)));
        assert!(!same(a, rect(0.0, 0.0, 360.0, 874.0)));
        assert!(!same(a, rect(0.0, 70.0, 361.0, 874.0)));
        assert!(!same(a, rect(0.0, 70.0, 360.0, 944.0)));
    }

    #[test]
    fn it_floats_when_asked_or_open_over_windows() {
        let dock = |topmost, hover| Dock {
            hwnd: 0,
            cfg: DockConfig { enabled: true, width: 360, auto_collapse: true, topmost },
            visible: true,
            hover,
            preview: None,
            last_reserved: None,
        };
        assert_eq!(level(&dock(true, false)), NSFloatingWindowLevel);
        assert_eq!(level(&dock(false, true)), NSFloatingWindowLevel);
        assert_eq!(level(&dock(false, false)), NSNormalWindowLevel);
    }

    #[test]
    fn it_never_joins_fullscreen_apps() {
        assert!(SPACES.contains(NSWindowCollectionBehavior::CanJoinAllSpaces));
        assert!(!SPACES.contains(NSWindowCollectionBehavior::FullScreenAuxiliary));
    }
}
