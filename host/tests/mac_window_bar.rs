//! On a Mac the window's own three buttons stand in the middle of the app's
//! header and can be clicked there, and so can the header beside them. The
//! window is made as the app's is, and never comes on the screen.

#[cfg(target_os = "macos")]
fn main() {
    use eternal_host::gui::{header_is_the_bar, window_buttons_in_the_header as place};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{class, msg_send};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    const HEADER: f64 = 44.0;
    // Titled, closable, miniaturizable, resizable, and the page under the
    // title.
    const UNDER_THE_TITLE: usize = 1 << 15;
    const STYLE: usize = 1 | 2 | 4 | 8 | UNDER_THE_TITLE;

    let frame = |width, height| NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(width, height));
    // SAFETY: plain AppKit calls on the main thread, with the arguments they
    // take.
    unsafe {
        let _app: Option<Retained<AnyObject>> = msg_send![class!(NSApplication), sharedApplication];
        let window: Retained<AnyObject> = {
            let new: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSWindow), alloc];
            let store: usize = 2;
            msg_send![new, initWithContentRect: frame(820.0, 640.0), styleMask: STYLE,
                backing: store, defer: true]
        };
        let () = msg_send![&*window, setReleasedWhenClosed: false];
        let () = msg_send![&*window, setTitlebarAppearsTransparent: true];
        let hidden: isize = 1;
        let () = msg_send![&*window, setTitleVisibility: hidden];

        let page: Retained<AnyObject> = msg_send![&*window, contentView];
        let root: Retained<AnyObject> = msg_send![&*page, superview];
        // The middle of each button, from the window's upper left.
        let buttons = || -> Vec<(f64, f64, Retained<AnyObject>)> {
            let () = msg_send![&*window, layoutIfNeeded];
            let outer: NSRect = msg_send![&*window, frame];
            let button = |which: usize| {
                let button: Retained<AnyObject> = msg_send![&*window, standardWindowButton: which];
                let bounds: NSRect = msg_send![&*button, bounds];
                let none = std::ptr::null::<AnyObject>();
                let at: NSRect = msg_send![&*button, convertRect: bounds, toView: none];
                let middle = at.origin.y + at.size.height / 2.0;
                (
                    at.origin.x + at.size.width / 2.0,
                    outer.size.height - middle,
                    button,
                )
            };
            (0..3).map(button).collect()
        };
        // Who gets a click there.
        let at = |x: f64, y: f64| -> Option<Retained<AnyObject>> {
            let outer: NSRect = msg_send![&*window, frame];
            msg_send![&*root, hitTest: NSPoint::new(x, outer.size.height - y)]
        };
        let is_right = |when: &str| {
            let buttons = buttons();
            for pair in buttons.windows(2) {
                assert!(
                    pair[0].0 + 14.0 < pair[1].0,
                    "{when}: {:?}",
                    (pair[0].0, pair[1].0)
                );
            }
            for (x, y, button) in &buttons {
                assert!((y - HEADER / 2.0).abs() <= 0.5, "{when}: {y}");
                for y in [y - 5.0, *y, y + 5.0] {
                    let hit = at(*x, y).expect("the button");
                    assert!(std::ptr::eq(&*hit, &**button), "{when}: {x}, {y}");
                }
            }
            for y in [2.0, HEADER / 2.0, HEADER - 2.0, HEADER + 20.0] {
                let hit = at(400.0, y).expect("the page");
                assert!(std::ptr::eq(&*hit, &*page), "{when}: the page at {y}");
            }
        };

        let taken = place(Some(window.clone()));
        is_right("at first");
        let last = buttons()[2].0;
        assert!(f64::from(taken[0]) > last + 14.0, "{taken:?}");
        assert_eq!(taken[1], 0.0);
        // Again and again, before each picture.
        assert_eq!(place(None), taken);
        is_right("again");

        // Nobody draws a picture here: the window says so itself.
        for (width, height) in [
            (1200.0, 800.0),
            (1201.0, 800.0),
            (1201.0, 700.0),
            (760.0, 480.0),
        ] {
            let () = msg_send![&*window, setFrame: frame(width, height), display: true];
            is_right(&format!("{width} x {height}"));
        }

        // Another look makes the system put them back. The next picture
        // follows that.
        let dark = objc2_foundation::NSString::from_str("NSAppearanceNameDarkAqua");
        let looks: Option<&AnyClass> = AnyClass::get(c"NSAppearance");
        let look: Option<Retained<AnyObject>> =
            msg_send![looks.expect("AppKit"), appearanceNamed: &*dark];
        let () = msg_send![&*window, setAppearance: look.as_deref()];
        assert_eq!(place(None), taken);
        is_right("in another look");

        // The usual title bar and back: the page keeps its size, the window
        // its upper edge, and the buttons are where any window has them.
        let usual: Retained<AnyObject> = {
            let new: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSWindow), alloc];
            let store: usize = 2;
            msg_send![new, initWithContentRect: frame(760.0, 480.0),
                styleMask: STYLE & !UNDER_THE_TITLE, backing: store, defer: true]
        };
        let () = msg_send![&*usual, setReleasedWhenClosed: false];
        let () = msg_send![&*usual, layoutIfNeeded];
        let button_frames = |window: &AnyObject| -> Vec<NSRect> {
            let () = msg_send![window, layoutIfNeeded];
            let button = |which: usize| {
                let button: Retained<AnyObject> = msg_send![window, standardWindowButton: which];
                let bounds: NSRect = msg_send![&*button, bounds];
                let none = std::ptr::null::<AnyObject>();
                msg_send![&*button, convertRect: bounds, toView: none]
            };
            (0..3).map(button).collect()
        };
        let sizes = || {
            let outer: NSRect = msg_send![&*window, frame];
            let inner: NSRect = msg_send![&*page, frame];
            (outer.origin.y + outer.size.height, inner.size)
        };
        let before = sizes();
        for turn in 0..3 {
            header_is_the_bar(false);
            assert_eq!(place(None), [0.0; 2], "the header has no buttons in it");
            assert_eq!(sizes(), before, "{turn}: usual");
            let style: usize = msg_send![&*window, styleMask];
            assert_eq!(style & UNDER_THE_TITLE, 0);
            let title: isize = msg_send![&*window, titleVisibility];
            assert_eq!(title, 0, "it has its name");
            let outer: NSRect = msg_send![&*window, frame];
            let one: NSRect = msg_send![&*usual, frame];
            assert_eq!(outer.size, one.size, "{turn}: as high as any window");
            assert_eq!(button_frames(&window), button_frames(&usual), "{turn}");

            header_is_the_bar(true);
            assert_eq!(sizes(), before, "{turn}: ours");
            assert_eq!(place(None), taken);
            is_right("taken again");
        }
    }
    println!("the window's buttons stand in the header, and in the usual bar without it");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
