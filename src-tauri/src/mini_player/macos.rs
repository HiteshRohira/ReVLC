//! macOS: AppKit frames in points, a shape AppKit keeps by itself, and a
//! window that stays put across Spaces and over other apps' fullscreen.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, ffi, msg_send, sel};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSEvent, NSPanel, NSScreen, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow, NSWindowButton,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize};
use tauri::Window;

use super::geometry::{Rect, Screen};

pub const PULLS: bool = true;

/// Where the pointer is watched. The area doesn't keep its watcher alive, so
/// it's taken off the view before they go.
struct Tracking {
    view: Retained<NSView>,
    area: Retained<NSTrackingArea>,
    _watcher: Retained<Watcher>,
}

impl Drop for Tracking {
    fn drop(&mut self) {
        self.view.removeTrackingArea(&self.area);
    }
}

/// What's undone when the window is itself again.
struct Undo {
    behaviour: NSWindowCollectionBehavior,
    tracking: Option<Tracking>,
    webview: Option<usize>,
}

thread_local! {
    static UNDO: RefCell<HashMap<String, Undo>> = RefCell::default();
    /// The web views that take the click that makes their window active.
    static EAGER: RefCell<HashSet<usize>> = RefCell::default();
    static FIRST_MOUSE: Cell<Option<Imp>> = const { Cell::new(None) };
}

fn ns_window(window: &Window) -> Option<&NSWindow> {
    let pointer = window.ns_window().ok()? as *const NSWindow;
    // SAFETY: Tauri's live NSWindow, which lasts as long as `window` is open.
    // Only used on the main thread.
    unsafe { pointer.as_ref() }
}

/// The height AppKit's coordinates, which start at the bottom of the main
/// screen, are turned over by.
fn flip(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm).firstObject().map_or(0.0, |s| s.frame().size.height)
}

fn from_ns(rect: NSRect, flip: f64) -> Rect {
    Rect { x: rect.origin.x, y: flip - rect.origin.y - rect.size.height, w: rect.size.width, h: rect.size.height }
}

fn to_ns(rect: Rect, flip: f64) -> NSRect {
    NSRect::new(NSPoint::new(rect.x, flip - rect.y - rect.h), NSSize::new(rect.w, rect.h))
}

/// For Windows, which can snap a mini player to half the screen.
pub fn unsnap(_: &Window) -> bool {
    false
}

/// Waits for a window to have left fullscreen: until the animation is over,
/// AppKit has the last word on its frame.
pub fn wait_for_window(window: &Window) {
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut still = 0;
    let mut last = None;
    while Instant::now() < deadline && still < 4 {
        std::thread::sleep(Duration::from_millis(60));
        let now = super::on_main(window, |w| {
            let ns = ns_window(w)?;
            (!ns.styleMask().contains(NSWindowStyleMask::FullScreen)).then(|| frame(w)).flatten()
        });
        let now = now.ok().flatten();
        still = if now.is_some() && now == last { still + 1 } else { 0 };
        last = now;
    }
}

/// A zoomed window is just a frame here, which is put back like any other.
pub fn unmaximize(_: &Window) -> bool {
    false
}

pub fn frame(window: &Window) -> Option<Rect> {
    Some(from_ns(ns_window(window)?.frame(), flip(MainThreadMarker::new()?)))
}

pub fn set_frame(window: &Window, to: Rect) {
    if let (Some(ns), Some(mtm)) = (ns_window(window), MainThreadMarker::new()) {
        ns.setFrame_display(to_ns(to, flip(mtm)), true);
    }
}

/// Slides the window there.
pub fn glide(window: &Window, to: Rect) {
    let (Some(ns), Some(mtm)) = (ns_window(window), MainThreadMarker::new()) else { return };
    if NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
        return set_frame(window, to);
    }
    ns.animator().setFrame_display(to_ns(to, flip(mtm)), true);
}

pub fn screens(_: &Window) -> Vec<Screen> {
    let Some(mtm) = MainThreadMarker::new() else { return Vec::new() };
    let flip = flip(mtm);
    NSScreen::screens(mtm).iter().map(|s| Screen { area: from_ns(s.visibleFrame(), flip), unit: 1.0 }).collect()
}

/// Whether the mouse button is down: the window may still be being dragged.
pub fn held(_: &Window) -> bool {
    NSEvent::pressedMouseButtons() != 0
}

pub fn set_aspect(window: &Window, aspect: f64) {
    if let Some(ns) = ns_window(window) {
        ns.setContentAspectRatio(NSSize::new(aspect * 1000.0, 1000.0));
    }
}

/// `hover` is told when the pointer comes over the window and leaves it. The
/// page isn't, while another app is active: WebKit only follows the pointer
/// in the active window.
pub fn enter(window: &Window, aspect: f64, hover: impl Fn(bool) + 'static) {
    let (Some(ns), Some(mtm)) = (ns_window(window), MainThreadMarker::new()) else { return };
    set_buttons_hidden(ns, true);
    set_aspect(window, aspect);
    let behaviour = ns.collectionBehavior();
    let own = NSWindowCollectionBehavior::Managed | NSWindowCollectionBehavior::FullScreenPrimary | NSWindowCollectionBehavior::MoveToActiveSpace;
    let floating = NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary;
    ns.setCollectionBehavior((behaviour & !own) | floating);
    set_floats_over_fullscreen(ns, true);

    let tracking = ns.contentView().map(|view| {
        let watcher = Watcher::new(mtm, Box::new(hover));
        let options = NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the watcher answers mouseEntered: and mouseExited:, and is
        // kept as long as the area is.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), NSRect::ZERO, options, Some(&watcher), None)
        };
        view.addTrackingArea(&area);
        Tracking { view, area, _watcher: watcher }
    });
    let label = window.label().to_string();
    UNDO.with(|u| u.borrow_mut().insert(label.clone(), Undo { behaviour, tracking, webview: None }));
    for webview in window.webviews() {
        let label = label.clone();
        let _ = webview.with_webview(move |webview| {
            let view = webview.inner();
            take_first_clicks(view);
            UNDO.with(|u| {
                if let Some(undo) = u.borrow_mut().get_mut(&label) {
                    undo.webview = Some(view as usize);
                }
            });
        });
    }
}

/// Stops following the window's pointer and clicks. It may be gone already.
pub fn forget(label: &str) -> Option<NSWindowCollectionBehavior> {
    let undo = UNDO.with(|u| u.borrow_mut().remove(label))?;
    if let Some(webview) = undo.webview {
        EAGER.with(|e| e.borrow_mut().remove(&webview));
    }
    drop(undo.tracking);
    Some(undo.behaviour)
}

pub fn leave(window: &Window) {
    let behaviour = forget(window.label());
    let (Some(ns), Some(behaviour)) = (ns_window(window), behaviour) else { return };
    // Setting the increments is how AppKit is told to forget the shape.
    ns.setContentResizeIncrements(NSSize::new(1.0, 1.0));
    set_floats_over_fullscreen(ns, false);
    ns.setCollectionBehavior(behaviour);
    set_buttons_hidden(ns, false);
}

/// Sets whether the window is of the "non-activating" style, the only one
/// macOS shows over other apps in fullscreen.
fn set_floats_over_fullscreen(window: &NSWindow, floats: bool) {
    let mask = window.styleMask();
    if floats {
        allow_panel_styles(window);
        window.setStyleMask(mask | NSWindowStyleMask::NonactivatingPanel);
    } else {
        window.setStyleMask(mask - NSWindowStyleMask::NonactivatingPanel);
    }
}

/// AppKit takes that style from panels only: each class of window says which
/// styles it can have. Tauri's is given the panels' answer. That method isn't
/// public: should it go, the mini player just isn't shown over fullscreen apps.
fn allow_panel_styles(window: &NSWindow) {
    let valid = sel!(_validateStyleMask:);
    let Some(method) = NSPanel::class().class_method(valid) else { return };
    // SAFETY: every object has this. It's the class the window was made as,
    // not the one that key-value observing may have put in front of it.
    let class: &AnyClass = unsafe { msg_send![window, class] };
    // SAFETY: a class method of NSWindow's that takes and returns a style
    // mask, for a subclass of NSWindow. Nothing's added if it has its own.
    unsafe {
        let types = ffi::method_getTypeEncoding(method);
        let _ = ffi::class_addMethod(std::ptr::from_ref(class.metaclass()).cast_mut(), valid, method.implementation(), types);
    }
}

/// The traffic lights would cover a good part of the picture.
fn set_buttons_hidden(window: &NSWindow, hidden: bool) {
    for button in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(button) = window.standardWindowButton(button) {
            button.setHidden(hidden);
        }
    }
}

/// Lets `webview` act on a click while another app is active, which macOS
/// otherwise uses up on activating the window: pausing the mini player
/// shouldn't take two clicks. Wry fixes this when the web view is made, for
/// good, so its answer is replaced by one that knows which views are mini.
fn take_first_clicks(webview: *mut c_void) {
    extern "C-unwind" fn accepts(this: &AnyObject, cmd: Sel, event: *mut AnyObject) -> Bool {
        if EAGER.with(|e| e.borrow().contains(&(this as *const AnyObject as usize))) {
            return Bool::YES;
        }
        match FIRST_MOUSE.get() {
            // SAFETY: the method this one replaced, with its own signature.
            Some(own) => unsafe {
                std::mem::transmute::<Imp, extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> Bool>(own)(this, cmd, event)
            },
            None => Bool::NO,
        }
    }
    if FIRST_MOUSE.get().is_none() {
        // SAFETY: a live WKWebView of Wry's class, on the main thread.
        let class: &AnyClass = unsafe { &*(webview as *const AnyObject) }.class();
        let Some(method) = class.instance_method(sel!(acceptsFirstMouse:)) else { return };
        // SAFETY: `accepts` has the method's signature, BOOL (id, SEL, NSEvent *).
        let own = unsafe {
            method.set_implementation(std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> Bool, Imp>(accepts))
        };
        FIRST_MOUSE.set(Some(own));
    }
    EAGER.with(|e| e.borrow_mut().insert(webview as usize));
}

define_class!(
    /// Hears from AppKit when the pointer comes and goes.
    // SAFETY: NSObject has no subclassing requirements, and there's no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ReVLCMiniPlayerWatcher"]
    #[ivars = Box<dyn Fn(bool)>]
    struct Watcher;

    impl Watcher {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            self.ivars()(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.ivars()(false);
        }
    }
);

impl Watcher {
    fn new(mtm: MainThreadMarker, hover: Box<dyn Fn(bool)>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(hover);
        // SAFETY: NSObject's plain initializer.
        unsafe { msg_send![super(this), init] }
    }
}
