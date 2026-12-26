//! Finds the host's shared memory from inside the camera service.

use std::ptr::NonNull;

use eternal_wire::camera::feed::{feed_bytes, section_names, Pictures, Wish, WISH_BYTES};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_FILE_INVALID, ERROR_SUCCESS, HANDLE, HLOCAL,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery, FILE_MAP, FILE_MAP_READ,
    FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT,
};
use windows::Win32::System::ProcessStatus::GetMappedFileNameW;
use windows::Win32::System::RemoteDesktop::{
    WTSEnumerateSessionsW, WTSFreeMemory, WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW,
};
use windows::Win32::System::Threading::GetCurrentProcess;

/// The right to ask who made a section.
const READ_CONTROL: u32 = 0x0002_0000;

/// The host's two sections, mapped.
pub struct Memory {
    pub pictures: Pictures,
    pub wish: Wish,
    // After their users: dropped last.
    _views: [View; 2],
}

// SAFETY: views belong to the process, not to a thread.
unsafe impl Send for Memory {}

impl Memory {
    /// The memory of this user's host, if it runs in any session.
    pub fn open(user_sid: &str) -> Option<Self> {
        sessions().into_iter().find_map(|session| {
            let [pictures, wish] = section_names(user_sid)
                .map(|name| HSTRING::from(format!("Session\\{session}\\{name}")));
            let picture_view = View::open(&pictures, FILE_MAP_READ, feed_bytes(), user_sid)?;
            let access = FILE_MAP_READ | FILE_MAP_WRITE;
            let wish_view = View::open(&wish, access, WISH_BYTES, user_sid)?;
            // SAFETY: both views are large enough and live as long.
            let (pictures, wish) =
                unsafe { (Pictures::new(picture_view.0), Wish::new(wish_view.0)) };
            pictures.is_known().then_some(Self {
                pictures,
                wish,
                _views: [picture_view, wish_view],
            })
        })
    }
}

struct View(NonNull<u8>);

impl View {
    fn open(name: &HSTRING, access: FILE_MAP, bytes: usize, owner: &str) -> Option<Self> {
        // SAFETY: the handle is closed below. The view keeps the section.
        unsafe {
            let section = OpenFileMappingW(access.0 | READ_CONTROL, false, name).ok()?;
            let view = belongs_to(section, owner)
                .then(|| MapViewOfFile(section, access, 0, 0, 0))
                .and_then(|view| NonNull::new(view.Value.cast::<u8>()))
                .map(Self);
            let _ = CloseHandle(section);
            view.filter(|view| view.holds(bytes))
        }
    }

    /// Whether so much memory is there, and stays. A section can also be only
    /// promised, or lie in a file that gets shorter.
    fn holds(&self, bytes: usize) -> bool {
        let start = self.0.as_ptr().cast_const();
        let mut checked = 0;
        while checked < bytes {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            let size = std::mem::size_of_val(&info);
            // SAFETY: asks only, and only about our own view: past its end is
            // memory of another base, or none.
            let known = unsafe { VirtualQuery(Some(start.add(checked).cast()), &mut info, size) };
            let ours = std::ptr::eq(info.AllocationBase.cast_const().cast(), start);
            if known == 0 || !ours || info.State != MEM_COMMIT || info.RegionSize == 0 {
                return false;
            }
            checked += info.RegionSize;
        }
        // It fails for a file with a longer name, too, with another error.
        let mut file = [0; 260];
        // SAFETY: as above.
        unsafe {
            GetMappedFileNameW(GetCurrentProcess(), start.cast(), &mut file) == 0
                && GetLastError() == ERROR_FILE_INVALID
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let view = MEMORY_MAPPED_VIEW_ADDRESS {
            Value: self.0.as_ptr().cast(),
        };
        // SAFETY: ours, and nothing uses it any more.
        let _ = unsafe { UnmapViewOfFile(view) };
    }
}

/// Whether the user made this section: another user on the PC could make one
/// of the same name.
fn belongs_to(section: HANDLE, user_sid: &str) -> bool {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let mut text = PWSTR::null();
    // SAFETY: `owner` points into `descriptor`, which is freed after its use.
    unsafe {
        let asked = GetSecurityInfo(
            section,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        );
        let same = asked == ERROR_SUCCESS
            && ConvertSidToStringSidW(owner, &mut text).is_ok()
            && text.to_string().is_ok_and(|sid| sid == user_sid);
        LocalFree(HLOCAL(text.0.cast()));
        LocalFree(HLOCAL(descriptor.0));
        same
    }
}

/// The ids of the PC's sessions.
fn sessions() -> Vec<u32> {
    let mut list = std::ptr::null_mut::<WTS_SESSION_INFOW>();
    let mut count = 0;
    // SAFETY: Windows gives `count` entries, freed after they are copied.
    unsafe {
        if WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut list, &mut count).is_err() {
            return Vec::new();
        }
        let ids = std::slice::from_raw_parts(list, count as usize)
            .iter()
            .map(|session| session.SessionId)
            .collect();
        WTSFreeMemory(list.cast());
        ids
    }
}
