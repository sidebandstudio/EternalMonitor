//! `CGVirtualDisplay`, the private CoreGraphics API, made the way
//! Chromium's `virtual_display_mac_util.mm` and the phase 0 probe make it:
//! HiDPI on, modes in points, `maxPixels` at the most pixels one of them is
//! drawn with, and a vendor ID and serial of its own (macOS 14 needs both).
//! Which of the modes a new display starts in is macOS' own choice, and it
//! isn't always a Retina one, so the wanted one is set afterwards.
//!
//! Every class and selector is checked at runtime before use, so a macOS
//! that drops or reshapes the API yields `DisplayError::Unavailable` and the
//! host falls back to mirroring, instead of crashing.
//!
//! Nothing in the test suite creates a display: the tests only look the
//! classes up.

use std::ffi::{c_uint, CStr};
use std::time::{Duration, Instant};

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{msg_send, sel};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CGSize};
use objc2_core_graphics::{
    kCGDisplayShowDuplicateLowResolutionModes, CGBeginDisplayConfiguration,
    CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration,
    CGConfigureDisplayWithDisplayMode, CGConfigureOption, CGDisplayBounds,
    CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode, CGDisplayMode, CGError,
    CGGetOnlineDisplayList,
};
use objc2_foundation::{NSArray, NSString};

use super::{
    size_of, DisplayError, DisplaySpec, VirtualDisplay, VirtualDisplayManager, PRODUCT_ID,
    VENDOR_ID,
};
use crate::arrangement::{NotMoved, Placement, Screen};
use crate::display_profile::fallback_refresh;
use crate::input::mac::display::DisplayBounds;

/// How long a new display may take to come online, and a released one to
/// go away (the probe's limits).
const ONLINE_TIMEOUT: Duration = Duration::from_secs(3);
const REMOVE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a new display's modes may take to be readable. A program sees
/// them once it has heard from the window server about the display, which can
/// be after the display is there.
const LISTED_TIMEOUT: Duration = Duration::from_secs(1);
/// How long macOS may take to show a display in a mode it was given.
const MODE_TIMEOUT: Duration = Duration::from_secs(2);
/// A display can be off macOS' list for a moment while the screens are
/// rearranged. One gone this long was taken away.
const BACK_BY: Duration = Duration::from_millis(500);
/// About a phone panel's density. Only HiDPI mode selection depends on it.
const PIXELS_PER_INCH: f64 = 413.0;

extern "C" {
    /// libdispatch. Global queues live for the process.
    fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut AnyObject;
}
/// `QOS_CLASS_USER_INITIATED`.
const QOS_USER_INITIATED: isize = 0x19;

/// The private classes, each checked for every selector the host sends.
struct Classes {
    descriptor: &'static AnyClass,
    settings: &'static AnyClass,
    mode: &'static AnyClass,
    display: &'static AnyClass,
}

fn class(name: &CStr, instance_selectors: &[Sel]) -> Result<&'static AnyClass, DisplayError> {
    let class = AnyClass::get(name)
        .ok_or_else(|| DisplayError::Unavailable(format!("no class {}", name.to_string_lossy())))?;
    for selector in instance_selectors {
        if class.instance_method(*selector).is_none() {
            return Err(DisplayError::Unavailable(format!(
                "{} has no {}",
                name.to_string_lossy(),
                selector.name().to_string_lossy()
            )));
        }
    }
    Ok(class)
}

impl Classes {
    fn load() -> Result<Self, DisplayError> {
        Ok(Self {
            descriptor: class(
                c"CGVirtualDisplayDescriptor",
                &[
                    sel!(setQueue:),
                    sel!(setName:),
                    sel!(setMaxPixelsWide:),
                    sel!(setMaxPixelsHigh:),
                    sel!(setSizeInMillimeters:),
                    sel!(setVendorID:),
                    sel!(setProductID:),
                    sel!(setSerialNum:),
                ],
            )?,
            settings: class(
                c"CGVirtualDisplaySettings",
                &[sel!(setModes:), sel!(setHiDPI:)],
            )?,
            mode: class(
                c"CGVirtualDisplayMode",
                &[sel!(initWithWidth:height:refreshRate:)],
            )?,
            display: class(
                c"CGVirtualDisplay",
                &[
                    sel!(initWithDescriptor:),
                    sel!(applySettings:),
                    sel!(displayID),
                ],
            )?,
        })
    }
}

/// Whether this macOS has the API in the shape the host uses. Creates
/// nothing.
pub fn available() -> Result<(), DisplayError> {
    Classes::load().map(|_| ())
}

/// Displays owned by this process. They go away when it exits.
pub struct CgVirtualDisplays {
    classes: Classes,
    /// Each display's ID and object.
    displays: Vec<(u32, Retained<AnyObject>)>,
}

impl CgVirtualDisplays {
    pub fn new() -> Result<Self, DisplayError> {
        Ok(Self {
            classes: Classes::load()?,
            displays: Vec::new(),
        })
    }

    fn settings_for(&self, spec: &DisplaySpec) -> Result<Retained<AnyObject>, DisplayError> {
        let profile = spec.profile;
        let rates = || std::iter::once(profile.refresh_hz).chain(fallback_refresh(profile));
        let mut modes = Vec::new();
        for ((width, height), refresh) in spec
            .sizes
            .iter()
            .flat_map(|size| rates().map(move |refresh| (*size, refresh)))
        {
            // SAFETY: the class answers alloc, and the selector was checked.
            let mode: Option<Retained<AnyObject>> = unsafe {
                let allocated: Allocated<AnyObject> = msg_send![self.classes.mode, alloc];
                msg_send![
                    allocated,
                    initWithWidth: width as c_uint,
                    height: height as c_uint,
                    refreshRate: f64::from(refresh)
                ]
            };
            modes.push(mode.ok_or_else(|| {
                DisplayError::ModeRejected(format!("{width}x{height}@{refresh} refused"))
            })?);
        }
        let modes = NSArray::from_retained_slice(&modes);
        // SAFETY: as above; the setters take an NSArray and an unsigned int.
        unsafe {
            let settings: Option<Retained<AnyObject>> = msg_send![self.classes.settings, new];
            let settings =
                settings.ok_or_else(|| DisplayError::CreateFailed("no settings object".into()))?;
            let _: () = msg_send![&*settings, setModes: &*modes];
            let _: () = msg_send![&*settings, setHiDPI: c_uint::from(profile.hidpi && !spec.plain)];
            Ok(settings)
        }
    }

    fn apply(&self, display: &AnyObject, spec: &DisplaySpec) -> Result<(), DisplayError> {
        let settings = self.settings_for(spec)?;
        // SAFETY: a live CGVirtualDisplay; selector checked.
        let applied: bool = unsafe { msg_send![display, applySettings: &*settings] };
        if applied {
            Ok(())
        } else {
            Err(DisplayError::ModeRejected(format!("{spec:?}")))
        }
    }
}

/// Whether macOS has the display now. `CGDisplayIsOnline` can't say: for a
/// display that is gone it answers -1, which reads as yes.
fn online(id: u32) -> bool {
    // More displays than a Mac has.
    let (mut ids, mut count) = ([0; 32], 0);
    // SAFETY: `ids` has the room it is said to have, and both live through
    // the call.
    let read = unsafe { CGGetOnlineDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    read == CGError::Success && ids.iter().take(count as usize).any(|online| *online == id)
}

fn wait_until(timeout: Duration, condition: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A mode macOS offers for a display.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Offered {
    points: (u32, u32),
    pixels_wide: u32,
    hz: f64,
}

impl Offered {
    fn of(mode: &CGDisplayMode) -> Self {
        let mode = Some(mode);
        Self {
            points: (
                CGDisplayMode::width(mode) as u32,
                CGDisplayMode::height(mode) as u32,
            ),
            pixels_wide: CGDisplayMode::pixel_width(mode) as u32,
            hz: CGDisplayMode::refresh_rate(mode),
        }
    }
}

/// Of the modes `offered`, the one with a desktop of `size`: drawn with
/// `scale` pixels a point if there is one, and then the smoothest.
fn best_mode(offered: &[Offered], size: (u32, u32), scale: u32) -> Option<usize> {
    let sharp = |mode: &Offered| mode.pixels_wide == size.0 * scale;
    offered
        .iter()
        .enumerate()
        .filter(|(_, mode)| mode.points == size)
        .max_by(|(_, a), (_, b)| (sharp(a), a.hz).partial_cmp(&(sharp(b), b.hz)).unwrap())
        .map(|(at, _)| at)
}

/// Every mode of a display, those drawn with one pixel a point and those
/// with two.
fn modes_of(id: u32) -> Vec<CFRetained<CGDisplayMode>> {
    // SAFETY: the key is CoreGraphics' own and the value a boolean, as it
    // asks; it answers with an array of display modes.
    unsafe {
        let options = CFDictionary::<CFString, CFBoolean>::from_slices(
            &[kCGDisplayShowDuplicateLowResolutionModes],
            &[CFBoolean::new(true)],
        );
        CGDisplayCopyAllDisplayModes(id, Some(options.as_opaque()))
            .map(|modes| CFRetained::cast_unchecked::<CFArray<CGDisplayMode>>(modes).to_vec())
            .unwrap_or_default()
    }
}

/// The modes of a display as they can be compared, and the one it is in.
fn offered(id: u32) -> (Vec<CFRetained<CGDisplayMode>>, Vec<Offered>) {
    let modes = modes_of(id);
    let offered = modes.iter().map(|mode| Offered::of(mode)).collect();
    (modes, offered)
}

fn mode_now(id: u32) -> Option<Offered> {
    CGDisplayCopyDisplayMode(id).map(|mode| Offered::of(&mode))
}

/// Gives the display this mode, for as long as the user is signed in.
fn show_in(id: u32, mode: &CGDisplayMode) -> Result<(), CGError> {
    let done = |error| match error {
        CGError::Success => Ok(()),
        error => Err(error),
    };
    let mut config = std::ptr::null_mut();
    // SAFETY: `config` is what the first call gives, used on this thread
    // only, and not after the call that ends it.
    unsafe {
        done(CGBeginDisplayConfiguration(&mut config))?;
        if let Err(error) = done(CGConfigureDisplayWithDisplayMode(
            config,
            id,
            Some(mode),
            None,
        )) {
            CGCancelDisplayConfiguration(config);
            return Err(error);
        }
        done(CGCompleteDisplayConfiguration(
            config,
            CGConfigureOption::ForSession,
        ))
    }
}

impl VirtualDisplayManager for CgVirtualDisplays {
    fn create(&mut self, spec: &DisplaySpec) -> Result<VirtualDisplay, DisplayError> {
        let profile = spec.profile;
        let millimetres = |pixels: u32| f64::from(pixels) / PIXELS_PER_INCH * 25.4;
        let scale = |size| if spec.plain { 1 } else { profile.scale(size) };
        let most = |side: fn((u32, u32)) -> u32| {
            let pixels = spec.sizes.iter().map(|size| side(*size) * scale(*size));
            pixels.max().unwrap_or(0)
        };
        // SAFETY: every selector was checked in `Classes::load`; argument
        // types follow Chromium's declarations (NSString, unsigned int,
        // CGSize, dispatch_queue_t).
        let display: Option<Retained<AnyObject>> = unsafe {
            let descriptor: Option<Retained<AnyObject>> = msg_send![self.classes.descriptor, new];
            let descriptor = descriptor
                .ok_or_else(|| DisplayError::CreateFailed("no descriptor object".into()))?;
            let queue = dispatch_get_global_queue(QOS_USER_INITIATED, 0);
            let _: () = msg_send![&*descriptor, setQueue: queue];
            let _: () = msg_send![&*descriptor, setName: &*NSString::from_str(&spec.name)];
            let _: () = msg_send![&*descriptor, setMaxPixelsWide: most(|size| size.0) as c_uint];
            let _: () = msg_send![&*descriptor, setMaxPixelsHigh: most(|size| size.1) as c_uint];
            let _: () = msg_send![
                &*descriptor,
                setSizeInMillimeters: CGSize {
                    width: millimetres(profile.width_px),
                    height: millimetres(profile.height_px),
                }
            ];
            let _: () = msg_send![&*descriptor, setVendorID: VENDOR_ID as c_uint];
            let _: () = msg_send![&*descriptor, setProductID: PRODUCT_ID as c_uint];
            let _: () = msg_send![&*descriptor, setSerialNum: spec.serial as c_uint];
            let allocated: Allocated<AnyObject> = msg_send![self.classes.display, alloc];
            msg_send![allocated, initWithDescriptor: &*descriptor]
        };
        let display =
            display.ok_or_else(|| DisplayError::CreateFailed(format!("{spec:?} was refused")))?;
        // SAFETY: a live CGVirtualDisplay; selector checked.
        let id: u32 = unsafe { msg_send![&*display, displayID] };
        // Dropping `display` on any failure below removes it again.
        let asked = Instant::now();
        self.apply(&display, spec)?;
        if !wait_until(ONLINE_TIMEOUT, || online(id)) {
            return Err(DisplayError::NotOnline(id));
        }
        let online_after = asked.elapsed();
        self.displays.push((id, display));
        let listed = wait_until(LISTED_TIMEOUT, || {
            mode_now(id).is_some() && !modes_of(id).is_empty()
        });
        tracing::info!(
            id,
            name = %spec.name,
            serial = spec.serial,
            ?profile,
            sizes = ?spec.sizes,
            plain = spec.plain,
            ?online_after,
            "Virtual display created"
        );
        tracing::info!(
            id,
            listed,
            after = ?asked.elapsed(),
            starts_in = ?mode_now(id),
            bounds = ?CGDisplayBounds(id),
            offers = ?offered(id).1,
            "What macOS made of it"
        );
        Ok(VirtualDisplay {
            id,
            serial: spec.serial,
            profile,
            bounds: CGDisplayBounds(id).into(),
        })
    }

    fn change_mode(
        &mut self,
        display: &VirtualDisplay,
        spec: &DisplaySpec,
    ) -> Result<VirtualDisplay, DisplayError> {
        // `maxPixels` and the rates are fixed at creation: a new display. The
        // same identity brings back its arrangement.
        self.remove(display)?;
        self.create(spec)
    }

    fn set_size(&mut self, display: &VirtualDisplay, size: (u32, u32)) -> Result<(), DisplayError> {
        let id = display.id;
        let (modes, offered) = offered(id);
        let refused = |why: String| DisplayError::ModeRejected(format!("{size:?}: {why}"));
        let best = best_mode(&offered, size, display.profile.scale(size))
            .ok_or_else(|| refused(format!("not among {offered:?}")))?;
        let (from, before) = (mode_now(id), CGDisplayBounds(id));
        if from == Some(offered[best]) {
            return Ok(());
        }
        let asked = Instant::now();
        let answer = show_in(id, &modes[best]);
        let answered = asked.elapsed();
        let has_it =
            || mode_now(id) == Some(offered[best]) && size_of(CGDisplayBounds(id).into()) == size;
        let done = answer.is_ok() && wait_until(MODE_TIMEOUT, has_it);
        tracing::info!(
            id,
            done,
            wanted = ?offered[best],
            ?from,
            now = ?mode_now(id),
            ?answer,
            ?answered,
            took = ?asked.elapsed(),
            ?before,
            after = ?CGDisplayBounds(id),
            online = online(id),
            "Changed the size of the virtual display"
        );
        match answer {
            Err(error) => Err(refused(format!("{error:?}"))),
            Ok(()) if !done => Err(refused(format!("macOS shows {:?}", mode_now(id)))),
            Ok(()) => Ok(()),
        }
    }

    fn remove(&mut self, display: &VirtualDisplay) -> Result<(), DisplayError> {
        let id = display.id;
        let Some(at) = self.displays.iter().position(|(made, _)| *made == id) else {
            return Ok(());
        };
        drop(self.displays.remove(at));
        let asked = Instant::now();
        if wait_until(REMOVE_TIMEOUT, || !online(id)) {
            tracing::info!(id, took = ?asked.elapsed(), "Virtual display removed");
            Ok(())
        } else {
            tracing::warn!(id, waited = ?asked.elapsed(), "Virtual display is still there");
            Err(DisplayError::StillOnline(id))
        }
    }

    fn bounds(&self, display: &VirtualDisplay) -> Option<DisplayBounds> {
        wait_until(BACK_BY, || online(display.id)).then(|| CGDisplayBounds(display.id).into())
    }

    fn move_to(&mut self, side: Placement) -> Result<Vec<Screen>, NotMoved> {
        crate::arrangement::move_to(&mut crate::arrangement::Mac, side)
    }

    fn screens(&mut self) -> Vec<Screen> {
        crate::arrangement::Displays::read(&mut crate::arrangement::Mac)
            .map_or_else(Vec::new, |(screens, _)| screens)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_class_or_selector_is_reported_not_crashed_on() {
        assert!(matches!(
            class(c"EternalMonitorNoSuchClass", &[]),
            Err(DisplayError::Unavailable(why)) if why.contains("EternalMonitorNoSuchClass")
        ));
        assert!(matches!(
            class(c"NSObject", &[sel!(eternalMonitorNoSuchSelector)]),
            Err(DisplayError::Unavailable(why)) if why.contains("eternalMonitorNoSuchSelector")
        ));
        assert!(class(c"NSObject", &[sel!(description)]).is_ok());
    }

    /// macOS answers -1 for a display it doesn't have. Read as yes, a
    /// removed display never went away, and quitting waited for it.
    #[test]
    fn a_display_that_is_gone_is_not_online() {
        assert!(!online(0x7fff_fff0));
    }

    #[test]
    fn the_wanted_size_is_taken_in_retina_and_at_the_highest_rate() {
        let mode = |points, pixels_wide, hz| Offered {
            points,
            pixels_wide,
            hz,
        };
        let normal = (2002, 1408);
        let offered = [
            mode((2670, 1878), 2670, 120.0),
            mode(normal, 2002, 120.0),
            mode(normal, 4004, 60.0),
            mode(normal, 4004, 120.0),
            mode((1334, 938), 1334, 120.0),
        ];
        assert_eq!(best_mode(&offered, normal, 2), Some(3));
        assert_eq!(best_mode(&offered, (2670, 1878), 1), Some(0));
        // Not in Retina, but the size that was asked for.
        assert_eq!(best_mode(&offered, (1334, 938), 2), Some(4));
        assert_eq!(best_mode(&offered, (1335, 939), 2), None);
    }

    #[test]
    fn this_macos_has_the_private_api_in_the_shape_the_host_uses() {
        // Looks the classes and selectors up; creates no display. macOS 14
        // and later all have them (the minimum the plan recommends).
        available().expect("CGVirtualDisplay API");
    }
}
