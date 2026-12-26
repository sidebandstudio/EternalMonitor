//! The keyboard layout the Mac uses now, read from macOS. Reading one asks
//! for no permission and changes nothing.
//!
//! macOS wants its input source calls on the main thread, and says there when
//! the user or an app switches. So the main thread reads the layout and the
//! input thread takes the last one read.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use dispatch2::DispatchQueue;
use objc2_core_foundation::{
    CFArray, CFData, CFDictionary, CFNotificationCenter, CFNotificationName,
    CFNotificationSuspensionBehavior, CFRetained, CFString, CFType,
};
use objc2_core_graphics::{CGEventSource, CGEventSourceStateID};
use parking_lot::Mutex;

use super::layout::{Held, KeyLayout};

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    static kTISPropertyInputSourceID: &'static CFString;
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    static kTISNotifySelectedKeyboardInputSourceChanged: &'static CFString;

    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut CFType;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut CFType;
    fn TISCreateInputSourceList(properties: *const CFDictionary, all: u8) -> *mut CFArray;
    /// Not a copy: it lives as long as the source.
    fn TISGetInputSourceProperty(source: *const CFType, key: &CFString) -> *const c_void;
    fn UCKeyTranslate(
        layout: *const c_void,
        kvk: u16,
        action: u16,
        modifiers: u32,
        keyboard_type: u32,
        options: u32,
        dead_keys: *mut u32,
        limit: usize,
        length: *mut usize,
        string: *mut u16,
    ) -> i32;
}

/// `shiftKey`, `cmdKey` and `optionKey` of Carbon's `Events.h`, as `UCKeyTranslate` takes
/// them: shifted right by 8.
const SHIFT: u32 = 0x02;
const COMMAND: u32 = 0x01;
const OPTION: u32 = 0x08;
/// `kUCKeyActionDown`.
const KEY_DOWN: u16 = 0;
/// `kUCKeyTranslateNoDeadKeysMask`: an accent key types its accent.
const NO_DEAD_KEYS: u32 = 1;

/// One layout's own table (`uchr`), which macOS translates keys with.
pub struct LayoutData {
    id: String,
    table: CFRetained<CFData>,
}

impl LayoutData {
    /// The layout in use, or the last one that types Latin letters if that
    /// one has no table. With an input method, such as a Japanese one, macOS
    /// names the layout it types with. Main thread only.
    pub fn current() -> Option<Self> {
        // SAFETY: both take nothing and give a +1 source or null.
        let current = unsafe { retained(TISCopyCurrentKeyboardLayoutInputSource()) };
        current.as_deref().and_then(Self::of).or_else(|| {
            let latin = unsafe { retained(TISCopyCurrentASCIICapableKeyboardLayoutInputSource()) };
            latin.as_deref().and_then(Self::of)
        })
    }

    /// A layout macOS comes with, in use or not, for tests. It isn't switched
    /// to. Main thread only.
    #[doc(hidden)]
    pub fn installed(id: &str) -> Option<Self> {
        let wanted = CFString::from_str(id);
        // SAFETY: a system constant.
        let key = unsafe { kTISPropertyInputSourceID };
        let filter = CFDictionary::from_slices(&[key], &[&*wanted]);
        // SAFETY: a valid filter that outlives the call; the list is +1 and
        // holds input sources.
        unsafe {
            let list = TISCreateInputSourceList((&raw const *filter).cast(), 1);
            let list = CFRetained::from_raw(NonNull::new(list)?);
            let first = (list.count() > 0).then(|| list.value_at_index(0))?;
            Self::of(first.cast::<CFType>().as_ref()?)
        }
    }

    fn of(source: &CFType) -> Option<Self> {
        // SAFETY: the properties have the types their names say, or are null,
        // and are retained before the source can go.
        unsafe {
            let table = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
            let table = NonNull::new(table.cast_mut())?.cast::<CFData>();
            let id = TISGetInputSourceProperty(source, kTISPropertyInputSourceID);
            Some(Self {
                id: id
                    .cast::<CFString>()
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
                table: CFRetained::retain(table),
            })
        }
    }

    /// What `kvk` types on a keyboard of `keyboard_type`.
    pub fn types(&self, kvk: u16, held: Held, keyboard_type: u32) -> Option<char> {
        let modifiers = [
            (held.shift, SHIFT),
            (held.command, COMMAND),
            (held.option, OPTION),
        ];
        let modifiers = modifiers.into_iter().filter(|(held, _)| *held);
        let modifiers = modifiers.fold(0, |all, (_, bit)| all | bit);
        let (mut dead, mut length, mut units) = (0u32, 0usize, [0u16; 4]);
        // SAFETY: the table is a `uchr` that outlives the call, and the
        // buffer holds as many units as it is said to.
        let status = unsafe {
            UCKeyTranslate(
                self.table.byte_ptr().cast(),
                kvk,
                KEY_DOWN,
                modifiers,
                keyboard_type,
                NO_DEAD_KEYS,
                &mut dead,
                units.len(),
                &mut length,
                units.as_mut_ptr(),
            )
        };
        if status != 0 {
            return None;
        }
        let mut typed = char::decode_utf16(units.into_iter().take(length)).flatten();
        // A key that types several characters is no shortcut for one.
        match (typed.next(), typed.next()) {
            (Some(one), None) if !one.is_control() => Some(one),
            _ => None,
        }
    }

    pub fn key_layout(&self, keyboard_type: u32) -> KeyLayout {
        KeyLayout::new(|kvk, held| self.types(kvk, held, keyboard_type))
    }
}

/// Takes over a +1 reference.
///
/// # Safety
/// `source` is null or a reference the caller owns.
unsafe fn retained(source: *mut CFType) -> Option<CFRetained<CFType>> {
    NonNull::new(source).map(|source| unsafe { CFRetained::from_raw(source) })
}

/// The kind of keyboard the host's own events claim to come from. Japanese
/// ones, for example, have other signs on some keys.
pub fn keyboard_type() -> u32 {
    let source = CGEventSource::new(CGEventSourceStateID::Private);
    CGEventSource::keyboard_type(source.as_deref())
}

/// The layout in use, for the input thread.
#[derive(Clone, Default)]
pub struct CurrentLayout(Arc<Mutex<Option<Arc<KeyLayout>>>>);

impl CurrentLayout {
    /// Reads the layout once the main thread runs, and again whenever it is
    /// switched, for as long as the app runs.
    pub fn follow() -> Self {
        let current = Self::default();
        let theirs = current.clone();
        DispatchQueue::main().exec_async(move || {
            theirs.look();
            // Watched until the process ends, so it is never freed.
            let observer: &'static Self = Box::leak(Box::new(theirs));
            let Some(center) = CFNotificationCenter::distributed_center() else {
                return;
            };
            // SAFETY: the observer lives forever, and the callback takes it
            // for what it is. The app hears it in the background too.
            unsafe {
                center.add_observer(
                    std::ptr::from_ref(observer).cast(),
                    Some(switched),
                    Some(kTISNotifySelectedKeyboardInputSourceChanged),
                    std::ptr::null(),
                    CFNotificationSuspensionBehavior::DeliverImmediately,
                );
            }
        });
        current
    }

    pub fn get(&self) -> Option<Arc<KeyLayout>> {
        self.0.lock().clone()
    }

    fn look(&self) {
        let data = LayoutData::current();
        let id = data.as_ref().map(|data| data.id.as_str());
        let layout = data.as_ref().map(|data| data.key_layout(keyboard_type()));
        let mut current = self.0.lock();
        if current.as_deref() != layout.as_ref() {
            tracing::info!(?id, "The Mac's keyboard layout for shortcuts");
            *current = layout.map(Arc::new);
        }
    }
}

unsafe extern "C-unwind" fn switched(
    _center: *mut CFNotificationCenter,
    observer: *mut c_void,
    _name: *const CFNotificationName,
    _object: *const c_void,
    _info: *const CFDictionary,
) {
    // SAFETY: registered with a `CurrentLayout` that is never freed.
    let current = unsafe { &*observer.cast::<CurrentLayout>() };
    current.look();
}
