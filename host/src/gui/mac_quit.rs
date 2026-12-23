//! Cmd+Q, Quit in the menu and Quit in the Dock. macOS answers all of them
//! with `terminate:`, which never closes the window, so the window gets the
//! chance to ask here (see [`super::quit_ask`]). A shutdown, a restart and
//! a sign-out come the same way and are never held up.

use std::sync::OnceLock;

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};

type Terminate = unsafe extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject);

struct Hook {
    /// Whether the window takes over from here.
    window_asks: Box<dyn Fn() -> bool + Send + Sync>,
    terminate: Terminate,
}

static HOOK: OnceLock<Hook> = OnceLock::new();

/// Before the app ends, `window_asks` may keep it: the window then closes
/// itself. On the main thread, once.
pub(super) fn ask_first(window_asks: impl Fn() -> bool + Send + Sync + 'static) {
    // SAFETY: plain AppKit calls on the main thread.
    let app: Option<&AnyObject> = unsafe { msg_send![class!(NSApplication), sharedApplication] };
    if let Some(app) = app {
        put_before(app.class(), Box::new(window_asks));
    }
}

/// Puts [`terminate`] before the `terminate:` of `class`, as winit does with
/// `sendEvent:`.
fn put_before(class: &AnyClass, window_asks: Box<dyn Fn() -> bool + Send + Sync>) {
    let Some(method) = class.instance_method(sel!(terminate:)) else {
        return;
    };
    // SAFETY: this is the signature of `terminate:`.
    let original = unsafe { std::mem::transmute::<Imp, Terminate>(method.implementation()) };
    let hook = Hook {
        window_asks,
        terminate: original,
    };
    if HOOK.set(hook).is_ok() {
        // SAFETY: ours has the same signature, asks nothing more of whoever
        // calls it, and finds the hook in its place.
        unsafe { method.set_implementation(std::mem::transmute::<Terminate, Imp>(terminate)) };
    }
}

unsafe extern "C-unwind" fn terminate(app: &AnyObject, sel: Sel, sender: *mut AnyObject) {
    let hook = HOOK.get().expect("set before this was");
    if !the_computer_goes() && (hook.window_asks)() {
        return;
    }
    // SAFETY: the original, called as macOS called this one.
    unsafe { (hook.terminate)(app, sel, sender) }
}

/// macOS says why only when it isn't the user quitting this app:
/// `kAEQuitReason` in `AERegistry.h`.
fn the_computer_goes() -> bool {
    const WHY: u32 = u32::from_be_bytes(*b"why?");
    // SAFETY: plain Foundation calls, each on what the one before returned.
    unsafe {
        let events: Option<&AnyObject> =
            msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
        let event: Option<&AnyObject> =
            events.and_then(|events| msg_send![events, currentAppleEvent]);
        let why: Option<&AnyObject> =
            event.and_then(|event| msg_send![event, attributeDescriptorForKeyword: WHY]);
        why.is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use objc2::rc::Retained;
    use objc2::runtime::NSObject;
    use objc2::{define_class, ClassType};

    use super::*;

    static ENDED: AtomicU32 = AtomicU32::new(0);
    static ASKS: AtomicBool = AtomicBool::new(false);

    define_class!(
        /// It is told to end as an app is, and only counts.
        #[unsafe(super(NSObject))]
        #[name = "EMTestApplication"]
        struct App;

        impl App {
            #[unsafe(method(terminate:))]
            fn terminate(&self, _sender: *mut AnyObject) {
                ENDED.fetch_add(1, Ordering::SeqCst);
            }
        }
    );

    #[test]
    fn the_window_can_keep_the_app_from_ending() {
        let quit = |app: &App| {
            let nobody: *mut AnyObject = std::ptr::null_mut();
            // SAFETY: the method above.
            let _: () = unsafe { msg_send![app, terminate: nobody] };
            ENDED.load(Ordering::SeqCst)
        };
        put_before(App::class(), Box::new(|| ASKS.load(Ordering::SeqCst)));
        // SAFETY: a plain `new`.
        let app: Retained<App> = unsafe { msg_send![App::class(), new] };
        assert_eq!(quit(&app), 1);
        ASKS.store(true, Ordering::SeqCst);
        assert_eq!(quit(&app), 1);
        ASKS.store(false, Ordering::SeqCst);
        assert_eq!(quit(&app), 2);
    }
}
