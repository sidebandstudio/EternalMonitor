//! The window's bar on a Mac. The page reaches to the window's top, under a
//! title bar that can't be seen, and the system's own three buttons stand in
//! the header. They stay the system's: only their place is ours. AppKit puts
//! them back whenever the window changes, so they are put there again. The
//! usual title bar comes back when the page isn't painted any more, or when
//! it is asked for.

use std::cell::Cell;

use eframe::egui;
use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{class, define_class, msg_send, sel, AnyThread};
use objc2_foundation::{NSPoint, NSRect, NSString};

use super::HEIGHT;

/// Close, minimize and zoom, as `NSWindowButton` counts them.
const BUTTONS: [usize; 3] = [0, 1, 2];
/// From the window's edge to the first of them.
const MARGIN: f64 = 20.0;
/// From the last of them to the header's own.
const AFTER: f64 = 16.0;
/// `NSWindowStyleMaskFullScreen`.
const FULL_SCREEN: usize = 1 << 14;
/// `NSWindowStyleMaskFullSizeContentView`.
const UNDER_THE_TITLE: usize = 1 << 15;

thread_local! {
    /// The app's window, which lives as long as the app.
    static WINDOW: Cell<Option<&'static AnyObject>> = const { Cell::new(None) };
    /// The header is the window's bar.
    static OURS: Cell<bool> = const { Cell::new(false) };
    /// Nobody asked for the usual one.
    static ALLOWED: Cell<bool> = const { Cell::new(false) };
    /// The page isn't painted any more.
    static BROKEN: Cell<bool> = const { Cell::new(false) };
}

define_class!(
    /// Hears that the window has another size.
    #[unsafe(super(NSObject))]
    #[name = "EternalMonitorWindowBar"]
    struct Watcher;

    impl Watcher {
        #[unsafe(method(resized:))]
        fn resized(&self, _: &AnyObject) {
            place();
        }
    }
);

/// What the page is to know before the window is made.
pub(super) fn under_the_title(window: egui::ViewportBuilder) -> egui::ViewportBuilder {
    window
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false)
}

/// `ours`: the window was made with [`under_the_title`].
pub(super) fn set_up(cc: &eframe::CreationContext<'_>, ours: bool) {
    let Ok(RawWindowHandle::AppKit(handle)) = cc.window_handle().map(|handle| handle.as_raw())
    else {
        return;
    };
    // SAFETY: the view is alive, on this thread, and in its window.
    let window: Option<Retained<AnyObject>> = unsafe {
        let view: &AnyObject = handle.ns_view.cast().as_ref();
        msg_send![view, window]
    };
    if let Some(window) = window {
        keep(window, ours);
    }
}

pub(super) fn is_ours() -> bool {
    OURS.get()
}

pub(super) fn follow(broken: bool) {
    if BROKEN.replace(broken) != broken {
        settle();
    }
}

pub(in crate::gui) fn allow(ours: bool) {
    ALLOWED.set(ours);
    settle();
}

fn settle() {
    let ours = ALLOWED.get() && !BROKEN.get();
    if let Some(window) = WINDOW.get() {
        if OURS.replace(ours) != ours {
            // SAFETY: plain AppKit calls on the main thread, with the
            // arguments they take.
            unsafe { take(window, ours) };
            place();
        }
    }
}

/// The page reaches under the title, or the usual title bar is above it. It
/// keeps its size, and the window its upper edge.
unsafe fn take(window: &AnyObject, ours: bool) {
    let style: usize = msg_send![window, styleMask];
    let page: Option<&AnyObject> = msg_send![window, contentView];
    let Some(page) = page else {
        return;
    };
    let size: NSRect = msg_send![page, frame];
    let zoomed: bool = msg_send![window, isZoomed];
    let outer: NSRect = msg_send![window, frame];
    let changed = match ours {
        true => style | UNDER_THE_TITLE,
        false => style & !UNDER_THE_TITLE,
    };
    let () = msg_send![window, setStyleMask: changed];
    let () = msg_send![window, setTitlebarAppearsTransparent: ours];
    let hidden = isize::from(ours);
    let () = msg_send![window, setTitleVisibility: hidden];
    if style & FULL_SCREEN == 0 && !zoomed {
        let mut frame: NSRect = msg_send![window, frameRectForContentRect: size];
        frame.origin = outer.origin;
        frame.origin.y += outer.size.height - frame.size.height;
        let () = msg_send![window, setFrame: frame, display: true];
    }
    // Now, or it puts the buttons back after they were placed.
    let () = msg_send![window, layoutIfNeeded];
    // Another style takes the keyboard from the page.
    let _: bool = msg_send![window, makeFirstResponder: page];
}

/// The buttons of `window` stand in the header from now on, if it is `ours`.
pub(in crate::gui) fn keep(window: Retained<AnyObject>, ours: bool) {
    OURS.set(ours);
    ALLOWED.set(ours);
    let window: &'static AnyObject = Box::leak(Box::new(window));
    WINDOW.set(Some(window));
    // SAFETY: the window is never let go of, and the watcher only lives for
    // it.
    unsafe {
        let watcher: Retained<Watcher> = msg_send![Watcher::alloc(), init];
        let center: Option<&AnyObject> = msg_send![class!(NSNotificationCenter), defaultCenter];
        if let Some(center) = center {
            let name = NSString::from_str("NSWindowDidResizeNotification");
            let () = msg_send![
                center,
                addObserver: &*watcher,
                selector: sel!(resized:),
                name: &*name,
                object: window
            ];
            std::mem::forget(watcher);
        }
    }
    place();
}

/// Puts the buttons in the middle of the header, unless they are. What the
/// header leaves them at its left and at its right, where they are in a
/// language written from there.
pub(in crate::gui) fn place() -> [f32; 2] {
    let Some(window) = WINDOW.get().filter(|_| OURS.get()) else {
        return [0.0; 2];
    };
    // SAFETY: plain AppKit calls on the main thread, each on what the one
    // before returned. Nothing is kept.
    unsafe { place_in(window) }.unwrap_or([0.0; 2])
}

unsafe fn place_in(window: &AnyObject) -> Option<[f32; 2]> {
    let style: usize = msg_send![window, styleMask];
    if style & FULL_SCREEN != 0 {
        // There they come down with the menu bar.
        return None;
    }
    let mut buttons = Vec::with_capacity(BUTTONS.len());
    for which in BUTTONS {
        let button: Option<&AnyObject> = msg_send![window, standardWindowButton: which];
        buttons.push(button?);
    }
    let bar: Option<&AnyObject> = msg_send![buttons[0], superview];
    let bar: Option<&AnyObject> = msg_send![bar?, superview];
    let bar = bar?;
    let outer: NSRect = msg_send![window, frame];
    let (width, high) = (outer.size.width, f64::from(HEIGHT));

    let mut frame: NSRect = msg_send![bar, frame];
    if frame.size.height != high || frame.origin.y != outer.size.height - high {
        frame.size.height = high;
        frame.origin.y = outer.size.height - high;
        let () = msg_send![bar, setFrame: frame];
    }
    let frames = |buttons: &[&AnyObject]| -> Vec<NSRect> {
        let frame = |button: &&AnyObject| msg_send![*button, frame];
        buttons.iter().map(frame).collect()
    };
    let now = frames(&buttons);
    let ends = |frames: &[NSRect]| {
        let left = frames.iter().map(|frame| frame.origin.x);
        let right = frames.iter().map(|frame| frame.origin.x + frame.size.width);
        (
            left.fold(f64::INFINITY, f64::min),
            right.fold(0.0, f64::max),
        )
    };
    let (left, right) = ends(&now);
    let at_the_left = left + right < width;
    // As far from each other as the system has them.
    let aside = match at_the_left {
        true => MARGIN - left,
        false => width - MARGIN - right,
    };
    for (button, frame) in buttons.iter().zip(&now) {
        let at = NSPoint::new(
            frame.origin.x + aside,
            ((high - frame.size.height) / 2.0).round(),
        );
        if at != frame.origin {
            let () = msg_send![*button, setFrameOrigin: at];
        }
    }
    let taken = (MARGIN + (right - left) + AFTER) as f32;
    Some(match at_the_left {
        true => [taken, 0.0],
        false => [0.0, taken],
    })
}

/// What a double click on a window's bar does on this Mac.
pub(super) fn double_click() {
    let Some(window) = WINDOW.get() else {
        return;
    };
    let none = std::ptr::null_mut::<AnyObject>();
    // SAFETY: plain AppKit calls on the main thread.
    unsafe {
        let defaults: Option<&AnyObject> = msg_send![class!(NSUserDefaults), standardUserDefaults];
        let key = NSString::from_str("AppleActionOnDoubleClick");
        let chosen: Option<Retained<NSString>> =
            defaults.and_then(|defaults| msg_send![defaults, stringForKey: &*key]);
        match chosen.map(|chosen| chosen.to_string()).as_deref() {
            Some("None") => {}
            Some("Minimize") => msg_send![window, performMiniaturize: none],
            _ => msg_send![window, performZoom: none],
        }
    }
}
