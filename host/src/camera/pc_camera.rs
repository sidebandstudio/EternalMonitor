//! The camera as Windows' programs see it: made once, and kept until the app
//! is removed. While the app doesn't run, it shows the DLL's still picture.

/// Why this PC has no camera for its programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Windows 10, a Windows without its media features, or a copy of the app
    /// that Setup didn't install. Nothing is said about a camera then.
    NotHere,
    /// Windows' camera service can load the DLL only on an Intel or AMD PC.
    Arm,
    /// Windows' own switches for the camera are off.
    AccessOff,
    /// Windows' error code.
    Failed(i32),
}

#[cfg(windows)]
pub use windows_impl::{make, remove, remove_if_requested, PcCamera};

#[cfg(windows)]
mod windows_impl {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::path::Path;
    use std::ptr::NonNull;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use eternal_wire::camera::feed::{
        feed_bytes, section_names, Pictures, Wish, CAMERA_NAME, CLASS_ID, SIZES, SLOTS,
        STALE_AFTER_MS, USER_ATTRIBUTE, WISH_BYTES,
    };
    use eternal_wire::name;
    use windows::core::{
        implement, s, w, Error, Interface, Result, GUID, HRESULT, HSTRING, PCSTR, PCWSTR, PWSTR,
    };
    use windows::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, BOOL, ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER,
        ERROR_NOT_SUPPORTED, E_ACCESSDENIED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, STILL_ACTIVE,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFSensorActivitiesReport, IMFSensorActivitiesReportCallback,
        IMFSensorActivitiesReportCallback_Impl, IMFSensorActivityMonitor, IMFVirtualCamera,
        MFVirtualCameraAccess, MFVirtualCameraAccess_CurrentUser, MFVirtualCameraLifetime,
        MFVirtualCameraLifetime_System, MFVirtualCameraType,
        MFVirtualCameraType_SoftwareCameraSource, MFSTARTUP_LITE,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_E_INVALIDREQUEST,
        MF_E_NOT_FOUND, MF_VERSION,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_KERNEL_OBJECT,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TokenUser, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_WRITE,
        MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    };
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::SystemInformation::{
        GetTickCount64, IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_ARM64,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetExitCodeProcess, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    use super::Problem;
    use crate::camera::{lock, words, Program, Programs, Taken};
    use crate::i18n::{self, Lang};
    use crate::startup::port;

    /// Windows is asked anew when it stays unclear for this long who has the
    /// camera. Sooner than a person is asked about a program.
    const ASK_ANEW_AFTER: Duration = Duration::from_millis(500);

    /// The camera in every program's list, and the memory behind it.
    pub struct PcCamera {
        user: String,
        pictures: Pictures,
        wish: Wish,
        last_picture: u64,
        /// The program that opened the camera, as Windows told the DLL, and
        /// whether it is the user's own. It may end while others go on.
        opener: Option<(u32, bool)>,
        /// By which name Windows knows the camera.
        link: Option<HSTRING>,
        watch: Option<Watch>,
        users: Arc<Mutex<Users>>,
        /// The next watch, until it has reported, and what it hears.
        anew: Option<(Option<Watch>, Arc<Mutex<Users>>)>,
        /// Since when it is unclear who has the camera, or Windows was asked.
        unclear_at: Instant,
        /// The programs of the last answer.
        programs: Vec<u32>,
        /// What programs call themselves, by their file.
        names: BTreeMap<String, Arc<OnceLock<Option<String>>>>,
        /// The still picture with these words, and when it was last shown.
        said: Option<(Words, Vec<u8>, u64)>,
        // After their users: dropped last.
        sections: [Section; 2],
    }

    /// For which size, which words, their language, and whether they are for
    /// somebody with an iPhone.
    type Words = (usize, &'static str, Lang, bool);

    /// Who has the camera open, as Windows reports it.
    #[derive(Default)]
    struct Users {
        /// One that is not the user's own, or that can't be told.
        stranger: bool,
        /// The user's own programs that take pictures.
        programs: Vec<u32>,
        /// Windows reported something.
        is_told: bool,
        /// The program that opened the camera, until Windows reports it. These
        /// may be the ones before it, or those that go on after it.
        unclear: Option<u32>,
    }

    /// Hears of every program that uses the camera.
    struct Watch(IMFSensorActivityMonitor);

    impl Drop for Watch {
        fn drop(&mut self) {
            // SAFETY: our own object. Nothing is reported after this.
            let _ = unsafe { self.0.Stop() };
        }
    }

    /// The camera for this user's programs, or with `false` none: it is out of
    /// their lists. For [`crate::camera::Camera::start`].
    pub fn make(on: bool) -> std::result::Result<Option<PcCamera>, Problem> {
        check()?;
        if on {
            PcCamera::open().map(Some)
        } else {
            remove().map(|()| None)
        }
    }

    /// Whether this PC can have the camera at all.
    fn check() -> std::result::Result<(), Problem> {
        if is_arm() {
            return Err(Problem::Arm);
        }
        if !is_registered() {
            return Err(Problem::NotHere);
        }
        Ok(())
    }

    impl PcCamera {
        /// Makes the camera if this user has none yet. Takes a moment, so not
        /// for the window's thread.
        pub fn open() -> std::result::Result<Self, Problem> {
            check()?;
            let mut camera = Self::without_windows_camera().map_err(problem)?;
            let made = find_or_make()?;
            // SAFETY: an object of our own.
            unsafe { made.Start(None) }.map_err(problem)?;
            camera.link = Some(link(&made).map_err(problem)?);
            camera.watch = camera.watch(&camera.users)?;
            Ok(camera)
        }

        /// Windows tells the DLL which program opened the camera. This hears of
        /// every other one that uses it along with that, and at first of all
        /// that use it now.
        fn watch(&self, users: &Arc<Mutex<Users>>) -> std::result::Result<Option<Watch>, Problem> {
            let Some(link) = &self.link else {
                return Ok(None);
            };
            // SAFETY: the types are those of Windows' headers. The pictures
            // stay mapped until the watch is dropped.
            unsafe {
                let create: CreateActivityMonitor =
                    from_windows(w!("mfsensorgroup.dll"), s!("MFCreateSensorActivityMonitor"))
                        .ok_or(Problem::NotHere)?;
                let joined: IMFSensorActivitiesReportCallback = Joined {
                    camera: link.clone(),
                    user: self.user.clone(),
                    pictures: Pictures::new(self.sections[0].start),
                    users: users.clone(),
                }
                .into();
                let mut watch = std::ptr::null_mut();
                create(joined.as_raw(), &mut watch).ok().map_err(problem)?;
                let watch = NonNull::new(watch).ok_or(Problem::Failed(0))?;
                let watch = IMFSensorActivityMonitor::from_raw(watch.as_ptr());
                watch.Start().map_err(problem)?;
                Ok(Some(Watch(watch)))
            }
        }

        /// Ends the doubt who has the camera. The program that opened it may
        /// have let go long ago, and then no report names it any more. A new
        /// watch says who is there now. Until then the old one goes on.
        fn ask_anew(&mut self) {
            if let Some((_, users)) = &self.anew {
                if lock(users).is_told {
                    (self.watch, self.users) = self.anew.take().unwrap_or_default();
                    return;
                }
            }
            if self.unclear_at.elapsed() < ASK_ANEW_AFTER {
                return;
            }
            self.unclear_at = Instant::now();
            let users = Arc::new(Mutex::new(Users {
                programs: lock(&self.users).programs.clone(),
                ..Users::default()
            }));
            match self.watch(&users) {
                Ok(watch) => self.anew = Some((watch, users)),
                Err(problem) => tracing::warn!(?problem, "Can't ask who has the camera"),
            }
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
                user,
                pictures,
                wish,
                last_picture: 0,
                opener: None,
                link: None,
                watch: None,
                users: Arc::default(),
                anew: None,
                unclear_at: Instant::now(),
                programs: Vec::new(),
                names: BTreeMap::new(),
                said: None,
                sections,
            })
        }

        /// The user whose camera this is, as the DLL knows them.
        pub fn user() -> String {
            user_sid().unwrap_or_default()
        }

        /// Who this program is, as far as Windows says. What it calls itself
        /// comes a moment later: its file may be on a network that is slow.
        fn who(&mut self, program: u32) -> Program {
            let path = port::image_path(program).map(|(path, _)| path);
            identity(program, path, |id, path| {
                let name = self.names.entry(id.to_owned()).or_insert_with(|| {
                    let name = Arc::new(OnceLock::new());
                    let (found, path) = (name.clone(), path.to_owned());
                    std::thread::spawn(move || {
                        let stem = || Some(Path::new(&path).file_stem()?.to_str()?.to_owned());
                        let name = port::description(&path).or_else(stem);
                        let _ = found.set(name.and_then(|name| shown(&name)));
                    });
                    name
                });
                name.get().cloned().flatten()
            })
        }
    }

    /// The program with this process id and file. `name` gives what the file
    /// says it is, by its id and path.
    fn identity(
        program: u32,
        path: Option<String>,
        name: impl FnOnce(&str, &str) -> Option<String>,
    ) -> Program {
        let id = path.as_ref().map(|path| path.to_lowercase());
        // Many programs show their window with this one.
        let id = id.filter(|id| !id.ends_with("\\msedgewebview2.exe"));
        let (Some(id), Some(path)) = (id, path) else {
            return Program {
                id: program.to_string(),
                name: None,
                file: None,
            };
        };
        Program {
            name: name(&id, &path),
            file: path.rsplit('\\').next().and_then(shown),
            id,
        }
    }

    /// A name a program made up, or `None` when nothing of it could be seen.
    fn shown(name: &str) -> Option<String> {
        Some(name::of_program(name)).filter(|name| !name.is_empty())
    }

    impl Programs for PcCamera {
        fn wanted(&mut self) -> Option<Taken> {
            let now = now_ms();
            let Some(asked) = self.wish.asked(now) else {
                self.pictures.let_see(None);
                self.opener = None;
                self.programs.clear();
                return None;
            };
            let before = self
                .opener
                .filter(|(program, _)| *program == asked.program)
                .map(|(_, is_ours)| is_ours);
            // Once it ended, others may go on with what it opened.
            let owner = belongs_to(asked.program, &self.user);
            let is_ours = owner.or(before) == Some(true);
            self.opener = Some((asked.program, is_ours));
            if before.is_none() {
                (self.anew, self.unclear_at) = (None, Instant::now());
            } else if lock(&self.users).unclear.is_some() && owner.is_some() {
                self.ask_anew();
            }
            {
                // Nobody joins while this lets the program in.
                let users = self.users.clone();
                let mut users = lock(&users);
                let mut programs = users.programs.clone();
                if before.is_none() {
                    users.unclear = Some(asked.program).filter(|new| !programs.contains(new));
                }
                // All of them count, until Windows says it or this one ended.
                if programs.is_empty() || users.unclear.is_some() && owner.is_some() {
                    programs.push(asked.program);
                }
                if programs != self.programs {
                    self.clear();
                    self.programs = programs;
                }
                let may_see = is_ours && !users.stranger;
                self.pictures.let_see(may_see.then_some(asked.program));
                if !may_see {
                    return None;
                }
            }
            let ago = Duration::from_millis(now.saturating_sub(asked.at_ms));
            Some(Taken {
                size: asked.size,
                at: Instant::now().checked_sub(ago)?,
                programs: self
                    .programs
                    .clone()
                    .into_iter()
                    .map(|program| self.who(program))
                    .collect(),
            })
        }

        fn show(&mut self, size: usize, draw: &mut dyn FnMut(&mut [u8])) {
            self.last_picture += 1;
            self.pictures.write(size, self.last_picture, now_ms(), draw);
        }

        fn say(&mut self, size: usize, words: &'static str) {
            let (now, wanted) = (
                now_ms(),
                (size, words, i18n::window(), i18n::window_for_iphone()),
            );
            let mut said = self.said.take().filter(|(words, ..)| *words == wanted);
            let (_, picture, at) = said.get_or_insert_with(|| {
                let (_, _, lang, iphone) = wanted;
                let words = i18n::about_device(iphone, || i18n::text_in(lang, words, &[]));
                (wanted, words::picture(SIZES[size], &words, lang), 0)
            });
            // The DLL shows no picture that is old.
            if now.saturating_sub(*at) >= STALE_AFTER_MS / 2 {
                *at = now;
                self.show(size, &mut |to| to.copy_from_slice(picture));
            }
            self.said = said;
        }

        fn clear(&mut self) {
            self.said = None;
            self.pictures.clear();
            self.last_picture += SLOTS;
        }
    }

    /// Hears which programs have a camera open, each time that changes.
    #[implement(IMFSensorActivitiesReportCallback)]
    struct Joined {
        camera: HSTRING,
        user: String,
        pictures: Pictures,
        users: Arc<Mutex<Users>>,
    }

    impl Joined {
        fn users(&self, report: Option<&IMFSensorActivitiesReport>) -> Result<Users> {
            let mut users = Users {
                is_told: true,
                ..Users::default()
            };
            // SAFETY: live objects.
            unsafe {
                let report = report.ok_or_else(Error::empty)?;
                let camera = match report.GetActivityReportByDeviceName(&self.camera) {
                    // Nobody has it.
                    Err(error) if error.code() == MF_E_NOT_FOUND => return Ok(users),
                    camera => camera?,
                };
                for index in 0..camera.GetProcessCount()? {
                    let activity = camera.GetProcessActivity(index)?;
                    let program = activity.GetProcessId()?;
                    if belongs_to(program, &self.user) != Some(true) {
                        users.stranger = true;
                    } else if activity.GetStreamingState()?.as_bool() {
                        users.programs.push(program);
                    }
                }
            }
            // In an order that only changes when they do.
            users.programs.sort_unstable();
            Ok(users)
        }

        fn heard(&self, mut users: Users) {
            let mut known = lock(&self.users);
            // The pictures may be another program's from now on. The app
            // empties the memory before it lets anyone in again.
            if users.stranger || users.programs != known.programs {
                self.pictures.let_see(None);
            }
            if users.stranger && !known.stranger {
                tracing::warn!("Another user's program opened the camera, so it shows nothing");
            }
            // It may be from before that program opened the camera.
            users.unclear = known
                .unclear
                .filter(|opener| !users.programs.contains(opener));
            *known = users;
        }
    }

    impl IMFSensorActivitiesReportCallback_Impl for Joined_Impl {
        fn OnActivitiesReport(&self, report: Option<&IMFSensorActivitiesReport>) -> Result<()> {
            // Who can't be told is a stranger.
            let users = self.users(report).unwrap_or_else(|error| {
                tracing::warn!(%error, "Windows doesn't say who has the camera open");
                Users {
                    stranger: true,
                    is_told: true,
                    ..Users::default()
                }
            });
            self.heard(users);
            Ok(())
        }
    }

    /// Whether this program is the user's own, or `None` when it has ended.
    /// Windows doesn't let every program ask that about one that runs as
    /// administrator: on this user's desktop it is theirs. Without a desktop,
    /// in session 0, it is not known, and so not theirs.
    fn belongs_to(program: u32, user: &str) -> Option<bool> {
        let mut state = STILL_ACTIVE.0 as u32;
        // SAFETY: a handle of our own, closed after its use.
        let owner = unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, program).and_then(|process| {
                let _ = GetExitCodeProcess(process, &mut state);
                let owner = user_of(process);
                let _ = CloseHandle(process);
                owner
            })
        };
        // Others may still hold on to one that has ended.
        if state != STILL_ACTIVE.0 as u32 {
            return None;
        }
        match owner {
            Ok(owner) => Some(owner == user),
            Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => None,
            Err(_) => Some(session_of(program).is_some_and(|session| {
                // SAFETY: always allowed.
                session != 0 && Some(session) == session_of(unsafe { GetCurrentProcessId() })
            })),
        }
    }

    fn session_of(program: u32) -> Option<u32> {
        let mut session = 0;
        // SAFETY: a live place for the answer.
        unsafe { ProcessIdToSessionId(program, &mut session) }.ok()?;
        Some(session)
    }

    /// The link by which Windows knows the camera, once it is started.
    fn link(camera: &IMFVirtualCamera) -> Result<HSTRING> {
        let mut text = PWSTR::null();
        // SAFETY: Windows allocates the text, freed after it is copied.
        unsafe {
            camera.GetAllocatedString(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                &mut text,
                &mut 0,
            )?;
            let link = text.to_hstring();
            CoTaskMemFree(Some(text.0.cast_const().cast()));
            link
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

    /// Whether the processor is an ARM one, which runs this app as if it were
    /// another.
    fn is_arm() -> bool {
        // SAFETY: the type is that of Windows' headers, with live places for
        // the answers.
        unsafe {
            let (mut ours, mut native) = Default::default();
            from_windows::<AskMachine>(w!("kernel32.dll"), s!("IsWow64Process2"))
                .is_some_and(|ask| ask(GetCurrentProcess(), &mut ours, &mut native).as_bool())
                && native == IMAGE_FILE_MACHINE_ARM64
        }
    }

    type AskMachine =
        unsafe extern "system" fn(HANDLE, *mut IMAGE_FILE_MACHINE, *mut IMAGE_FILE_MACHINE) -> BOOL;
    type StartMedia = unsafe extern "system" fn(u32, u32) -> HRESULT;
    type CreateActivityMonitor =
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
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
    unsafe fn from_windows<F: Copy>(library: PCWSTR, name: PCSTR) -> Option<F> {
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
        // SAFETY: this process, which needs no closing.
        unsafe { user_of(GetCurrentProcess()) }
    }

    /// The SID of the user a process runs as.
    ///
    /// # Safety
    /// `process` must be a live handle.
    unsafe fn user_of(process: HANDLE) -> Result<String> {
        // Room for a TOKEN_USER and the longest SID behind it, aligned.
        let mut buffer = [0u64; 16];
        let mut length = 0;
        let mut token = HANDLE::default();
        let mut text = PWSTR::null();
        // SAFETY: the SID lies in `buffer`, and Windows' text is freed after
        // it is copied.
        unsafe {
            OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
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
                let make = |name| {
                    CreateFileMappingW(
                        INVALID_HANDLE_VALUE,
                        Some(&attributes),
                        PAGE_READWRITE,
                        0,
                        bytes as u32,
                        name,
                    )
                };
                let section = make(PCWSTR(name.as_ptr()));
                let was_there = GetLastError() == ERROR_ALREADY_EXISTS;
                // The service may still hold the one of the app's last run. Any
                // other is not used.
                let same = !was_there
                    || make(PCWSTR::null()).is_ok_and(|ours| {
                        let same = section.as_ref().is_ok_and(|theirs| {
                            rights_of(*theirs).is_some_and(|rights| Some(rights) == rights_of(ours))
                        });
                        let _ = CloseHandle(ours);
                        same
                    });
                LocalFree(HLOCAL(descriptor.0));
                let section = section?;
                if !same {
                    let _ = CloseHandle(section);
                    return Err(ERROR_ALREADY_EXISTS.into());
                }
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

    /// Who made a section and who may open it, as Windows writes that.
    fn rights_of(section: HANDLE) -> Option<String> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let mut text = PWSTR::null();
        let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        // SAFETY: live places for the answers, freed after they are copied.
        unsafe {
            GetSecurityInfo(
                section,
                SE_KERNEL_OBJECT,
                what,
                None,
                None,
                None,
                None,
                Some(&mut descriptor),
            )
            .ok()
            .ok()?;
            let written = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                what,
                &mut text,
                None,
            );
            LocalFree(HLOCAL(descriptor.0));
            written.ok()?;
            let rights = text.to_string().ok();
            LocalFree(HLOCAL(text.0.cast()));
            rights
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

    #[cfg(test)]
    mod tests {
        use std::process::{Child, Command, Stdio};

        use eternal_wire::camera::feed::Asked;

        use super::*;

        /// The memory's name is the user's, so one test at a time.
        static ONE: Mutex<()> = Mutex::new(());

        /// Another program of this user.
        struct Another(Child);

        impl Another {
            fn new() -> Self {
                let ping = Command::new("ping")
                    .args(["-n", "60", "127.0.0.1"])
                    .stdout(Stdio::null())
                    .spawn();
                Self(ping.unwrap())
            }
        }

        impl Drop for Another {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        fn camera() -> (PcCamera, Joined) {
            let camera = PcCamera::without_windows_camera().unwrap();
            let joined = Joined {
                camera: HSTRING::new(),
                user: camera.user.clone(),
                // SAFETY: each test keeps the camera as long.
                pictures: unsafe { Pictures::new(camera.sections[0].start) },
                users: camera.users.clone(),
            };
            (camera, joined)
        }

        fn using(programs: &[u32]) -> Users {
            Users {
                programs: programs.to_vec(),
                is_told: true,
                ..Users::default()
            }
        }

        /// Who takes pictures, when `opener` opened the camera.
        fn taken(camera: &mut PcCamera, opener: u32) -> Option<Vec<Program>> {
            camera.wish.ask(Asked {
                size: 2,
                program: opener,
                at_ms: now_ms(),
            });
            camera.wanted().map(|taken| taken.programs)
        }

        fn has_picture(camera: &PcCamera) -> bool {
            camera.pictures.newest(2, now_ms()).is_some()
        }

        /// Another one may go on with what the first one opened. What it was
        /// shown is hidden before the app looks again, and gone before the
        /// other one sees anything.
        #[test]
        fn others_never_see_the_last_picture() {
            let _alone = lock(&ONE);
            let ((mut camera, joined), another) = (camera(), Another::new());
            let (me, other) = (std::process::id(), another.0.id());
            joined.heard(using(&[me]));
            assert_eq!(taken(&mut camera, me).unwrap().len(), 1);
            camera.show(2, &mut |to| to.fill(90));
            assert!(camera.pictures.may_be_seen_by(me) && has_picture(&camera));

            for programs in [vec![me, other], vec![other]] {
                joined.heard(using(&programs));
                assert!(!camera.pictures.may_be_seen_by(me), "{programs:?}");
                let taken = taken(&mut camera, me).unwrap();
                assert!(taken
                    .iter()
                    .any(|program| program.id.ends_with("\\ping.exe")));
                assert_eq!(taken.len(), programs.len());
                assert!(camera.pictures.may_be_seen_by(me) && !has_picture(&camera));
                camera.show(2, &mut |to| to.fill(90));
            }
        }

        #[test]
        fn another_users_program_hides_the_picture_until_it_is_gone() {
            let _alone = lock(&ONE);
            let (mut camera, joined) = camera();
            let me = std::process::id();
            joined.heard(using(&[me]));
            assert!(taken(&mut camera, me).is_some());
            assert!(camera.pictures.may_be_seen_by(me));
            joined.heard(Users {
                stranger: true,
                ..using(&[me])
            });
            assert!(!camera.pictures.may_be_seen_by(me), "at once");
            assert!(taken(&mut camera, me).is_none());
            assert!(!camera.pictures.may_be_seen_by(me), "and it stays so");
            joined.heard(using(&[me]));
            assert!(taken(&mut camera, me).is_some());
            assert!(camera.pictures.may_be_seen_by(me));
        }

        /// Windows' report names another one than the program that opened the
        /// camera: the one before it, or one that goes on with what it opened.
        #[test]
        fn until_windows_reports_the_program_that_opened_it_all_of_them_count() {
            let _alone = lock(&ONE);
            let ((mut camera, joined), mut another) = (camera(), Another::new());
            let (me, other) = (std::process::id(), another.0.id());
            joined.heard(using(&[other]));
            assert_eq!(taken(&mut camera, other).unwrap().len(), 1);
            camera.show(2, &mut |to| to.fill(90));
            assert_eq!(taken(&mut camera, me).unwrap().len(), 2);
            assert!(!has_picture(&camera));
            // Late, and from before.
            joined.heard(using(&[other]));
            assert_eq!(taken(&mut camera, me).unwrap().len(), 2);
            joined.heard(using(&[me]));
            let one = taken(&mut camera, me).unwrap();
            assert_eq!(one.len(), 1);

            // Its report came first, and there is no other.
            assert_eq!(taken(&mut camera, other).unwrap().len(), 2);
            assert_eq!(taken(&mut camera, other).unwrap().len(), 2);
            // It has ended, though this test still holds on to it.
            another.0.kill().unwrap();
            another.0.wait().unwrap();
            let goes_on = taken(&mut camera, other).unwrap();
            assert_eq!((goes_on.len(), &goes_on[0].id), (1, &one[0].id));
        }

        /// The one that opened the camera let go before anybody looked. It must
        /// not keep the others from it for as long as it runs.
        #[test]
        fn a_program_that_let_go_counts_only_until_windows_is_asked_anew() {
            let _alone = lock(&ONE);
            let ((mut camera, joined), another) = (camera(), Another::new());
            let (me, other) = (std::process::id(), another.0.id());
            joined.heard(using(&[me]));
            assert_eq!(taken(&mut camera, other).unwrap().len(), 2);
            assert!(camera.anew.is_none());
            std::thread::sleep(ASK_ANEW_AFTER);
            assert_eq!(taken(&mut camera, other).unwrap().len(), 2);
            let hears = |camera: &PcCamera| Joined {
                camera: HSTRING::new(),
                user: camera.user.clone(),
                // SAFETY: as above.
                pictures: unsafe { Pictures::new(camera.sections[0].start) },
                users: camera.anew.as_ref().unwrap().1.clone(),
            };
            let anew = hears(&camera);
            assert_eq!(taken(&mut camera, other).unwrap().len(), 2, "no answer yet");
            anew.heard(using(&[me]));
            assert_eq!(taken(&mut camera, other).unwrap().len(), 1);
            assert_eq!(taken(&mut camera, other).unwrap().len(), 1);
            // The new watch is the one that counts now.
            anew.heard(using(&[me, other]));
            assert_eq!(taken(&mut camera, other).unwrap().len(), 2);

            // An answer about one is none about the next that opens it.
            anew.heard(using(&[other]));
            assert_eq!(taken(&mut camera, me).unwrap().len(), 2);
            std::thread::sleep(ASK_ANEW_AFTER);
            taken(&mut camera, me);
            let anew = hears(&camera);
            taken(&mut camera, other);
            anew.heard(using(&[other]));
            assert_eq!(taken(&mut camera, me).unwrap().len(), 2);
        }

        #[test]
        fn a_program_is_known_by_its_file() {
            let called = |_: &str, path: &str| Some(path.to_owned());
            let of = |program, path: &str| identity(program, Some(path.into()), called);
            let one = of(1, r"C:\Apps\MyCam.exe");
            assert_eq!(one, of(2, r"C:\Apps\MyCam.exe"));
            assert_eq!(one.id, of(2, r"c:\apps\mycam.EXE").id);
            assert_ne!(one.id, of(1, r"D:\Apps\MyCam.exe").id);
            assert_eq!(one.file.as_deref(), Some("MyCam.exe"));
            assert_eq!(one.name.as_deref(), Some(r"C:\Apps\MyCam.exe"));
            // Every one of these is another program's window.
            let shared = r"C:\Edge\MsEdgeWebView2.exe";
            assert_ne!(of(1, shared).id, of(2, shared).id);
            assert_eq!(of(1, shared).name, None);
        }
    }
}
