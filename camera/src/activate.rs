//! What Windows asks the DLL for: an object it writes attributes to, and which
//! then hands out the camera.

use std::ffi::c_void;
use std::sync::OnceLock;

use eternal_wire::camera::feed::CLASS_ID;
use windows::core::{
    implement, IUnknown, Interface, Result, GUID, HRESULT, PCWSTR, PROPVARIANT, PWSTR,
};
use windows::Win32::Foundation::{
    BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_POINTER, S_FALSE,
};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFActivate_Impl, IMFAttributes, IMFAttributes_Impl, IMFMediaSourceEx,
    MFCreateAttributes, MFT_TRANSFORM_CLSID_Attribute, MF_ATTRIBUTES_MATCH_TYPE, MF_ATTRIBUTE_TYPE,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};

use crate::source::Source;

/// The service ends soon after the last program let go of its cameras, and
/// lets go of the DLL then.
///
/// # Safety
/// Called by Windows.
#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

/// # Safety
/// Called by Windows, with ids it can read and a place for the answer.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    interface: *const GUID,
    object: *mut *mut c_void,
) -> HRESULT {
    if class.is_null() || interface.is_null() || object.is_null() {
        return E_POINTER;
    }
    *object = std::ptr::null_mut();
    if *class != GUID::from_u128(CLASS_ID) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    IUnknown::from(Factory).query(interface, object)
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Option<&IUnknown>,
        interface: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        if object.is_null() || interface.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: checked above.
        unsafe { *object = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let activate: IMFActivate = Activate::new()?.into();
        // SAFETY: checked above.
        unsafe { activate.query(interface, object) }.ok()
    }

    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

#[implement(IMFActivate)]
struct Activate {
    attributes: IMFAttributes,
    source: OnceLock<IMFMediaSourceEx>,
}

impl Activate {
    fn new() -> Result<Self> {
        let attributes = attributes()?;
        // SAFETY: a live store.
        unsafe { attributes.SetGUID(&MFT_TRANSFORM_CLSID_Attribute, &GUID::from_u128(CLASS_ID))? };
        Ok(Self {
            attributes,
            source: OnceLock::new(),
        })
    }
}

/// An empty store.
pub fn attributes() -> Result<IMFAttributes> {
    let mut store = None;
    // SAFETY: a place for the answer.
    unsafe { MFCreateAttributes(&mut store, 8)? };
    store.ok_or_else(|| E_POINTER.into())
}

impl IMFActivate_Impl for Activate_Impl {
    fn ActivateObject(&self, interface: *const GUID, object: *mut *mut c_void) -> Result<()> {
        if object.is_null() || interface.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: checked above.
        unsafe { *object = std::ptr::null_mut() };
        let source = match self.source.get() {
            Some(source) => source,
            None => {
                let made = Source::create(&self.attributes)?;
                self.source.get_or_init(|| made)
            }
        };
        // SAFETY: checked above.
        unsafe { source.query(interface, object) }.ok()
    }

    fn ShutdownObject(&self) -> Result<()> {
        Ok(())
    }

    fn DetachObject(&self) -> Result<()> {
        Ok(())
    }
}

/// Passes a call on to the store as it came.
macro_rules! forward {
    ($($name:ident($($arg:ident: $type:ty),*);)*) => {
        $(fn $name(&self, $($arg: $type),*) -> Result<()> {
            // SAFETY: the caller's arguments, unchanged, for the same method.
            unsafe {
                (self.attributes.vtable().$name)(self.attributes.as_raw(), $($arg),*).ok()
            }
        })*
    };
}
macro_rules! forward_answer {
    ($($name:ident($($arg:ident: $type:ty),*) -> $answer:ty;)*) => {
        $(fn $name(&self, $($arg: $type),*) -> Result<$answer> {
            let mut answer = Default::default();
            // SAFETY: as above, with a place for the answer.
            unsafe {
                (self.attributes.vtable().$name)(self.attributes.as_raw(), $($arg,)* &mut answer)
                    .map(|| answer)
            }
        })*
    };
}

type Key = *const GUID;

impl IMFAttributes_Impl for Activate_Impl {
    forward! {
        GetString(key: Key, value: PWSTR, size: u32, length: *mut u32);
        GetAllocatedString(key: Key, value: *mut PWSTR, length: *mut u32);
        GetBlob(key: Key, value: *mut u8, size: u32, length: *mut u32);
        GetAllocatedBlob(key: Key, value: *mut *mut u8, size: *mut u32);
        GetUnknown(key: Key, interface: Key, value: *mut *mut c_void);
        DeleteItem(key: Key);
        DeleteAllItems();
        SetUINT32(key: Key, value: u32);
        SetUINT64(key: Key, value: u64);
        SetDouble(key: Key, value: f64);
        SetGUID(key: Key, value: Key);
        SetBlob(key: Key, value: *const u8, size: u32);
        LockStore();
        UnlockStore();
    }
    forward_answer! {
        GetItemType(key: Key) -> MF_ATTRIBUTE_TYPE;
        GetUINT32(key: Key) -> u32;
        GetUINT64(key: Key) -> u64;
        GetDouble(key: Key) -> f64;
        GetGUID(key: Key) -> GUID;
        GetStringLength(key: Key) -> u32;
        GetBlobSize(key: Key) -> u32;
        GetCount() -> u32;
    }

    fn GetItem(&self, key: Key, value: *mut PROPVARIANT) -> Result<()> {
        // SAFETY: the caller's place for the answer, or null for none.
        unsafe { self.attributes.GetItem(key, Some(value)) }
    }

    fn GetItemByIndex(&self, index: u32, key: *mut GUID, value: *mut PROPVARIANT) -> Result<()> {
        // SAFETY: as above.
        unsafe { self.attributes.GetItemByIndex(index, key, Some(value)) }
    }

    fn SetItem(&self, key: Key, value: *const PROPVARIANT) -> Result<()> {
        // SAFETY: the caller's value.
        unsafe { self.attributes.SetItem(key, value) }
    }

    fn CompareItem(&self, key: Key, value: *const PROPVARIANT) -> Result<BOOL> {
        // SAFETY: the caller's value.
        unsafe { self.attributes.CompareItem(key, value) }
    }

    fn Compare(
        &self,
        theirs: Option<&IMFAttributes>,
        match_type: MF_ATTRIBUTES_MATCH_TYPE,
    ) -> Result<BOOL> {
        // SAFETY: live objects.
        unsafe { self.attributes.Compare(theirs, match_type) }
    }

    fn SetString(&self, key: Key, value: &PCWSTR) -> Result<()> {
        // SAFETY: the caller's string.
        unsafe { self.attributes.SetString(key, *value) }
    }

    fn SetUnknown(&self, key: Key, value: Option<&IUnknown>) -> Result<()> {
        // SAFETY: live objects.
        unsafe { self.attributes.SetUnknown(key, value) }
    }

    fn CopyAllItems(&self, to: Option<&IMFAttributes>) -> Result<()> {
        // SAFETY: live objects.
        unsafe { self.attributes.CopyAllItems(to) }
    }
}
