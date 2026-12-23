//! The camera as Windows' programs see it: made once, and kept until the app
//! is removed. While the app doesn't run, it shows the DLL's still picture.

/// Why this PC has no camera for its programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Windows 10, a Windows without its media features, or a copy of the app
    /// that Setup didn't install. Nothing is said about a camera then.
    NotHere,
    /// Windows' own switches for the camera are off.
    AccessOff,
    /// Windows' error code.
    Failed(i32),
}

#[cfg(windows)]
pub use windows_impl::{remove, remove_if_requested, PcCamera};

#[cfg(windows)]
mod windows_impl {
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::time::Duration;

    use eternal_wire::camera::feed::{
        feed_bytes, section_names, Pictures, Wish, CAMERA_NAME, CLASS_ID, SLOTS, USER_ATTRIBUTE,
        WISH_BYTES,
    };
    use windows::core::{s, w, Error, Interface, Result, GUID, HRESULT, HSTRING, PCSTR, PWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, LocalFree, ERROR_NOT_SUPPORTED, E_ACCESSDENIED, HANDLE, HLOCAL,
        INVALID_HANDLE_VALUE,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFVirtualCamera, MFVirtualCameraAccess, MFVirtualCameraAccess_CurrentUser,
        MFVirtualCameraLifetime, MFVirtualCameraLifetime_System, MFVirtualCameraType,
        MFVirtualCameraType_SoftwareCameraSource, MFSTARTUP_LITE, MF_E_INVALIDREQUEST, MF_VERSION,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_WRITE,
        MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    };
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use super::Problem;
    use crate::camera::Programs;

    /// The camera in every program's list, and the memory behind it.
    pub struct PcCamera {
        pictures: Pictures,
        wish: Wish,
        last_picture: u64,
        // After their users: dropped last.
        _sections: [Section; 2],
    }

    impl PcCamera {
        /// Makes the camera if this user has none yet. Takes a moment, so not
        /// for the window's thread.
        pub fn open() -> std::result::Result<Self, Problem> {
            if !is_registered() {
                return Err(Problem::NotHere);
            }
            let camera = Self::without_windows_camera().map_err(problem)?;
            // SAFETY: an object of our own.
            unsafe { find_or_make()?.Start(None) }.map_err(problem)?;
            Ok(camera)
        }

        /// The memory alone, as the DLL's tests need it.
        pub fn without_windows_camera() -> Result<Self> {
            let user = user_sid()?;
            let [pictures_name, wish_name] = section_names(&user);
            let sections = [
                Section::create(&pictures_name, feed_bytes(), &user, "GR")?,
                Section::create(&wish_name, WISH_BYTES, &user, "GRGW")?,
            ];
            // SAFETY: the views are large enough and live as long.
            let (pictures, wish) = unsafe {
                (
                    Pictures::new(sections[0].start),
                    Wish::new(sections[1].start),
                )
            };
            pictures.begin();
            Ok(Self {
                pictures,
                wish,
                last_picture: 0,
                _sections: sections,
            })
        }

        /// The user whose camera this is, as the DLL knows them.
        pub fn user() -> String {
            user_sid().unwrap_or_default()
        }
    }

    impl Programs for PcCamera {
        fn wanted(&self) -> Option<usize> {
            self.wish.asked(now_ms())
        }

        fn show(&mut self, size: usize, draw: &mut dyn FnMut(&mut [u8])) {
            self.last_picture += 1;
            self.pictures.write(size, self.last_picture, now_ms(), draw);
        }

        fn clear(&mut self) {
            self.pictures.clear();
            self.last_picture += SLOTS;
        }
    }

    /// The argument Setup starts the app with before it removes the DLL.
    const REMOVE_ARG: &str = "--remove-camera";

    /// Setup waits for the removal, and Windows' camera service may hang.
    const REMOVE_WITHIN: Duration = Duration::from_secs(10);

    /// Runs `REMOVE_ARG`, when this process was started for it, and ends it.
    pub fn remove_if_requested() {
        if std::env::args_os()
            .nth(1)
            .is_some_and(|arg| arg == REMOVE_ARG)
        {
            let (done, removed) = std::sync::mpsc::channel();
            std::thread::spawn(move || done.send(remove()));
            let removed = removed.recv_timeout(REMOVE_WITHIN);
            std::process::exit(i32::from(!matches!(removed, Ok(Ok(())))));
        }
    }

    /// Takes the camera out of every program's list, if it is there.
    pub fn remove() -> std::result::Result<(), Problem> {
        // SAFETY: an object of our own.
        match unsafe { find_or_make()?.Remove() } {
            // Never started, so in no list.
            Err(error) if error.code() == MF_E_INVALIDREQUEST => Ok(()),
            removed => removed.map_err(problem),
        }
    }

    fn problem(error: Error) -> Problem {
        match error.code() {
            E_ACCESSDENIED => Problem::AccessOff,
            code => Problem::Failed(code.0),
        }
    }

    fn now_ms() -> u64 {
        // SAFETY: always allowed.
        unsafe { GetTickCount64() }
    }

    /// Whether Setup registered the DLL.
    fn is_registered() -> bool {
        let key = HSTRING::from(format!(
            "SOFTWARE\\Classes\\CLSID\\{{{:?}}}\\InprocServer32",
            GUID::from_u128(CLASS_ID)
        ));
        // SAFETY: asks for no value, only whether it is there.
        unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                &key,
                None,
                RRF_RT_REG_SZ,
                None,
                None,
                None,
            )
            .is_ok()
        }
    }

    type StartMedia = unsafe extern "system" fn(u32, u32) -> HRESULT;
    type CreateVirtualCamera = unsafe extern "system" fn(
        MFVirtualCameraType,
        MFVirtualCameraLifetime,
        MFVirtualCameraAccess,
        *const u16,
        *const u16,
        *const GUID,
        u32,
        *mut *mut c_void,
    ) -> HRESULT;

    /// A function of Windows that not every Windows has. Linked as usual, a
    /// missing one would keep the whole app from starting.
    ///
    /// # Safety
    /// `F` must be the function's type.
    unsafe fn from_windows<F: Copy>(library: windows::core::PCWSTR, name: PCSTR) -> Option<F> {
        let library = LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let function = GetProcAddress(library, name)?;
        Some(std::mem::transmute_copy(&function))
    }

    /// This user's camera. Windows gives back the one that is there.
    fn find_or_make() -> std::result::Result<IMFVirtualCamera, Problem> {
        // SAFETY: the types are those of Windows' headers, and the texts live
        // through the calls.
        unsafe {
            let start: StartMedia =
                from_windows(w!("mfplat.dll"), s!("MFStartup")).ok_or(Problem::NotHere)?;
            let create: CreateVirtualCamera =
                from_windows(w!("mfsensorgroup.dll"), s!("MFCreateVirtualCamera"))
                    .ok_or(Problem::NotHere)?;
            // Already done on this thread is as good.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            start(MF_VERSION, MFSTARTUP_LITE).ok().map_err(problem)?;
            let name = HSTRING::from(CAMERA_NAME);
            let class = HSTRING::from(format!("{{{:?}}}", GUID::from_u128(CLASS_ID)));
            let mut camera = std::ptr::null_mut();
            create(
                MFVirtualCameraType_SoftwareCameraSource,
                MFVirtualCameraLifetime_System,
                MFVirtualCameraAccess_CurrentUser,
                name.as_ptr(),
                class.as_ptr(),
                std::ptr::null(),
                0,
                &mut camera,
            )
            .ok()
            .map_err(problem)?;
            let camera = NonNull::new(camera).ok_or(Problem::Failed(0))?;
            let camera = IMFVirtualCamera::from_raw(camera.as_ptr());
            let user = HSTRING::from(user_sid().map_err(problem)?);
            camera
                .SetString(&GUID::from_u128(USER_ATTRIBUTE), &user)
                .map_err(problem)?;
            Ok(camera)
        }
    }

    /// The SID of the user the app runs as.
    fn user_sid() -> Result<String> {
        // Room for a TOKEN_USER and the longest SID behind it, aligned.
        let mut buffer = [0u64; 16];
        let mut length = 0;
        let mut token = HANDLE::default();
        let mut text = PWSTR::null();
        // SAFETY: the SID lies in `buffer`, and Windows' text is freed after
        // it is copied.
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            let asked = GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                std::mem::size_of_val(&buffer) as u32,
                &mut length,
            );
            let _ = CloseHandle(token);
            asked?;
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let sid = text.to_string();
            LocalFree(HLOCAL(text.0.cast()));
            sid.map_err(|_| ERROR_NOT_SUPPORTED.into())
        }
    }

    /// Shared memory of ours.
    struct Section {
        section: HANDLE,
        start: NonNull<u8>,
    }

    // SAFETY: a handle and a view belong to the process, not to a thread.
    unsafe impl Send for Section {}

    impl Section {
        /// Memory only this user, Windows' camera service and Windows itself
        /// may open; the last two only for `service_access`.
        fn create(name: &str, bytes: usize, user: &str, service_access: &str) -> Result<Self> {
            let rights = HSTRING::from(format!(
                "O:{user}D:P(A;;GA;;;{user})(A;;{service_access};;;LS)(A;;{service_access};;;SY)"
            ));
            let name = HSTRING::from(format!("Local\\{name}"));
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            // SAFETY: live arguments; the descriptor is freed after its use.
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    &rights,
                    SDDL_REVISION_1,
                    &mut descriptor,
                    None,
                )?;
                let attributes = SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: descriptor.0,
                    bInheritHandle: false.into(),
                };
                // One that is still there, held by the service since the app
                // last ran, is the same and is used on.
                let section = CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    Some(&attributes),
                    PAGE_READWRITE,
                    0,
                    bytes as u32,
                    &name,
                );
                LocalFree(HLOCAL(descriptor.0));
                let section = section?;
                let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, bytes);
                match NonNull::new(view.Value.cast()) {
                    Some(start) => Ok(Self { section, start }),
                    None => {
                        let error = Error::from_win32();
                        let _ = CloseHandle(section);
                        Err(error)
                    }
                }
            }
        }
    }

    impl Drop for Section {
        fn drop(&mut self) {
            let view = MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.start.as_ptr().cast(),
            };
            // SAFETY: ours, and nothing uses it any more.
            unsafe {
                let _ = UnmapViewOfFile(view);
                let _ = CloseHandle(self.section);
            }
        }
    }
}
