//! One host per installation. Two hosts from the same install would share the
//! virtual display and the port, and an update from either one closes both
//! (Setup's /CLOSEAPPLICATIONS), cutting the other one's stream. A second
//! launch brings the running window forward and exits.
//!
//! The key is the executable plus the settings folder, so test harnesses that
//! give each host its own APPDATA keep running side by side. Both are resolved
//! from open handles to their final paths, so a short (8.3) name, a junction
//! or a `\\?\` spelling of the same install reaches the same key. The mutex
//! is per Windows session.
//!
//! The first host owns the mutex for its whole life, so Windows marks it
//! abandoned when that process ends however it ends. A copy started by
//! "Restart EternalMonitor" (`relaunch`) waits on it for the old host to exit
//! instead of showing the old window. An ordinary launch shows it and exits
//! at once. A host with no window to show is starting, quitting or has
//! crashed, and still owns the mutex for a moment: the launch then waits up
//! to [`EXIT_WAIT`] for the window, or for the mutex.
//!
//! Quitting can take much longer, as Windows removes the virtual display. A
//! host that says so ([`note_closing`]) is waited for up to [`CLOSING_WAIT`],
//! and the launch then starts. If the user started it, a small sign says why
//! nothing opens yet. One launch shows it; any other the user starts
//! meanwhile leaves the opening to that one.
//!
//! The mutex's default security admits the creator's logon, so a normal
//! launch opens one a "Run as administrator" copy of the same user created.
//! A copy elevated with another account's password, as a standard user's
//! is, creates one this launch may not open. Being refused it still means a
//! host from this install is running.
use std::path::Path;
use std::time::Duration;

/// How often a restart copy that may not open the mutex tries again.
const DENIED_RETRY: Duration = Duration::from_millis(250);

/// How long an ordinary launch waits for a host without a window, and how
/// often it looks for one meanwhile.
const EXIT_WAIT: Duration = Duration::from_secs(3);
const EXIT_STEP: Duration = Duration::from_millis(100);

/// How long it waits for a host that is closing. The virtual display's
/// Disable task may run 35 s, then its worker 5 s.
const CLOSING_WAIT: Duration = Duration::from_secs(45);
/// How long of that passes without a word.
const SIGN_AFTER: Duration = Duration::from_secs(2);

/// `Local\EternalMonitor-<hash>` for this executable and settings folder.
pub fn mutex_name(exe: &Path, app_data: &Path) -> String {
    let key = format!(
        "{}\n{}",
        exe.display().to_string().to_lowercase(),
        app_data.display().to_string().to_lowercase()
    );
    let digest = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    let hex: String = digest.as_ref()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!(r"Local\EternalMonitor-{hex}")
}

/// Held for the life of the process.
pub struct Guard {
    #[cfg(windows)]
    _handle: windows::Win32::Foundation::HANDLE,
    /// Why the check could not be made, if it could not. Taken before
    /// logging starts, so the host logs it once its log is open.
    pub problem: Option<String>,
}

/// `None` when another host from this installation is already running. With
/// `show` its window has then been brought to the front.
pub fn acquire(show: bool) -> Option<Guard> {
    launch(
        claim_install,
        |answers| running_window(show, answers),
        is_closing,
        || closing_sign(show),
    )
}

/// This host closes from here on: a launch waits for it to be gone. Windows
/// takes the word back with the process.
pub fn note_closing() {
    #[cfg(windows)]
    if let Some(name) = install_name("closing") {
        use windows::Win32::System::Threading::CreateEventW;
        let _ = unsafe { CreateEventW(None, true, false, &name) };
    }
}

#[cfg(windows)]
fn is_closing() -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED};
    use windows::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
    let Some(name) = install_name("closing") else {
        return false;
    };
    match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &name) } {
        Ok(event) => {
            let _ = unsafe { CloseHandle(event) };
            true
        }
        // A host elevated as another user made it.
        Err(error) => error.code() == ERROR_ACCESS_DENIED.to_hresult(),
    }
}

#[cfg(not(windows))]
fn is_closing() -> bool {
    false
}

/// The sign that says the old host is still closing, for a launch the user
/// started. `None` when another launch shows it.
#[cfg(windows)]
fn closing_sign(show: bool) -> Option<impl Sized> {
    if !show || !crate::startup::dialogs_wanted() {
        return Some(None);
    }
    let only = claim_named(
        &install_name("closing-sign")?.to_string_lossy(),
        Duration::ZERO,
    )?;
    Some(Some((crate::gui::ClosingSign::show(), only)))
}

#[cfg(not(windows))]
fn closing_sign(_show: bool) -> Option<()> {
    Some(())
}

/// An ordinary launch: `claim` waits so long for the mutex, and `window`
/// says whether the running host has a window. A crashed one's window can
/// stay while Windows reports the crash, but doesn't answer: only the last
/// look takes one that doesn't. While the host is `closing`, the launch
/// waits for the mutex alone and holds what `sign` gives; it ends when
/// another launch has the sign.
fn launch<G, S>(
    mut claim: impl FnMut(Duration) -> Option<G>,
    mut window: impl FnMut(bool) -> bool,
    mut closing: impl FnMut() -> bool,
    mut sign: impl FnMut() -> Option<S>,
) -> Option<G> {
    let (mut without_window, mut while_closing) = (EXIT_WAIT, CLOSING_WAIT);
    let mut shown = None;
    let mut step = Duration::ZERO;
    loop {
        if let Some(guard) = claim(step) {
            return Some(guard);
        }
        let left = if closing() {
            if while_closing.is_zero() {
                return None;
            }
            if shown.is_none() && CLOSING_WAIT - while_closing >= SIGN_AFTER {
                shown = Some(sign()?);
            }
            &mut while_closing
        } else {
            shown = None;
            if window(!without_window.is_zero()) || without_window.is_zero() {
                return None;
            }
            &mut without_window
        };
        step = EXIT_STEP.min(*left);
        *left -= step;
    }
}

/// For a copy started by "Restart EternalMonitor": waits up to `timeout`
/// for the running host from this installation to exit, then holds the
/// mutex. `None` when that host still runs at the deadline.
pub fn take_over(timeout: Duration) -> Option<Guard> {
    claim_install(timeout)
}

fn claim_install(wait: Duration) -> Option<Guard> {
    let exe = std::env::current_exe().ok()?;
    let Some(app_data) = crate::settings::app_data_dir() else {
        return Some(Guard::none());
    };
    // The settings folder may not exist yet on a first run.
    let _ = std::fs::create_dir_all(&app_data);
    claim_named(&mutex_name(&canonical(&exe), &canonical(&app_data)), wait)
}

/// What this installation keeps beside its mutex: `show`, the event a later
/// launch sets to ask the running host for its window; `closing`, the event
/// there while that host closes; `closing-sign`, held by the launch that
/// says so.
#[cfg(any(windows, test))]
fn beside(mutex_name: &str, what: &str) -> String {
    format!("{mutex_name}-{what}")
}

#[cfg(windows)]
fn install_name(what: &str) -> Option<windows::core::HSTRING> {
    let exe = std::env::current_exe().ok()?;
    let app_data = crate::settings::app_data_dir()?;
    let mutex = mutex_name(&canonical(&exe), &canonical(&app_data));
    Some(beside(&mutex, what).into())
}

/// Show requests from later launches ([`acquire`]), for a host that
/// Windows started at sign-in: its window must not go to the taskbar once
/// the user started EternalMonitor again. True once for each request.
#[cfg(windows)]
pub fn show_requests() -> Box<dyn FnMut() -> bool> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    struct Event(HANDLE);
    impl Drop for Event {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    // Auto-reset: each wait that sees it set clears it.
    let event = install_name("show")
        .and_then(|name| unsafe { CreateEventW(None, false, false, &name) }.ok())
        .map(Event);
    Box::new(move || {
        event
            .as_ref()
            .is_some_and(|event| unsafe { WaitForSingleObject(event.0, 0) } == WAIT_OBJECT_0)
    })
}

/// No second launches to hear outside Windows.
#[cfg(not(windows))]
pub fn show_requests() -> Box<dyn FnMut() -> bool> {
    Box::new(|| false)
}

/// Windows' named mutex, as the check uses it. Tests fake it.
pub trait NamedMutex {
    type Handle;
    /// Opens the mutex, creating it owned by the calling thread when it
    /// doesn't exist yet. Returns the handle and whether it existed (and so
    /// is not ours); `None` when it exists but this launch may not open it.
    fn create(&mut self) -> Result<Option<(Self::Handle, bool)>, String>;
    /// Waits up to `timeout` to own the mutex: true once its owner released
    /// it or exited (abandoned), false at the deadline.
    fn wait(&mut self, handle: &Self::Handle, timeout: Duration) -> Result<bool, String>;
    fn close(&mut self, handle: Self::Handle);
}

/// The outcome of the check.
#[derive(Debug, PartialEq, Eq)]
pub enum Claim<H> {
    /// This launch is the host and owns the mutex.
    Owned(H),
    /// Another host runs, still at the end of the wait.
    Running,
    /// The check itself failed; the launch goes ahead and logs why.
    Unchecked(Option<H>, String),
}

/// Whether this launch may be the host, waiting up to `wait` for a running
/// one to exit. A mutex this launch may not open is a running host too.
pub fn claim<M: NamedMutex>(mutex: &mut M, wait: Duration) -> Claim<M::Handle> {
    let mut wait = wait;
    let (handle, existed) = loop {
        match mutex.create() {
            Ok(Some(created)) => break created,
            Ok(None) if wait.is_zero() => return Claim::Running,
            // Without a handle it can't wait on the mutex, so it tries to
            // open it again until its time is up.
            Ok(None) => {
                let pause = DENIED_RETRY.min(wait);
                std::thread::sleep(pause);
                wait -= pause;
            }
            // Never refuse to start because the check itself failed.
            Err(error) => return Claim::Unchecked(None, error),
        }
    };
    if !existed {
        return Claim::Owned(handle);
    }
    match mutex.wait(&handle, wait) {
        Ok(true) => Claim::Owned(handle),
        Ok(false) => {
            mutex.close(handle);
            Claim::Running
        }
        Err(error) => Claim::Unchecked(Some(handle), error),
    }
}

/// The final path of an existing file or folder, as Windows resolves it from
/// an open handle (links followed, short names expanded, `\\?\` removed).
/// Falls back to the path as given when it can't be opened.
pub fn canonical(path: &Path) -> std::path::PathBuf {
    resolve(path).unwrap_or_else(|| path.to_path_buf())
}

#[cfg(windows)]
fn resolve(path: &Path) -> Option<std::path::PathBuf> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    // FILE_FLAG_BACKUP_SEMANTICS opens folders too; no access needed.
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(0x7)
        .custom_flags(0x0200_0000)
        .open(path)
        .ok()?;
    let handle = windows::Win32::Foundation::HANDLE(file.as_raw_handle());
    eternal_updater::win::final_path(handle)
        .ok()
        .map(std::path::PathBuf::from)
}

#[cfg(not(windows))]
fn resolve(path: &Path) -> Option<std::path::PathBuf> {
    std::fs::canonicalize(path).ok()
}

#[cfg(windows)]
impl Drop for Guard {
    fn drop(&mut self) {
        if !self._handle.is_invalid() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self._handle);
            }
        }
    }
}

impl Guard {
    fn none() -> Self {
        Self {
            #[cfg(windows)]
            _handle: windows::Win32::Foundation::HANDLE::default(),
            problem: None,
        }
    }
}

#[cfg(windows)]
struct Win32Mutex(windows::core::HSTRING);

#[cfg(windows)]
impl NamedMutex for Win32Mutex {
    type Handle = windows::Win32::Foundation::HANDLE;

    fn create(&mut self) -> Result<Option<(Self::Handle, bool)>, String> {
        use windows::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        match unsafe { CreateMutexW(None, true, &self.0) } {
            Ok(handle) => Ok(Some((
                handle,
                unsafe { GetLastError() } == ERROR_ALREADY_EXISTS,
            ))),
            // A host elevated as another user holds it.
            Err(error) if error.code() == ERROR_ACCESS_DENIED.to_hresult() => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn wait(&mut self, handle: &Self::Handle, timeout: Duration) -> Result<bool, String> {
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::WaitForSingleObject;
        let millis = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        match unsafe { WaitForSingleObject(*handle, millis) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(windows::core::Error::from_win32().to_string()),
        }
    }

    fn close(&mut self, handle: Self::Handle) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
    }
}

/// `None` when another host still holds `name` after `wait`.
#[cfg(windows)]
pub fn claim_named(name: &str, wait: Duration) -> Option<Guard> {
    match claim(&mut Win32Mutex(name.into()), wait) {
        Claim::Owned(handle) => Some(Guard {
            _handle: handle,
            problem: None,
        }),
        Claim::Running => None,
        Claim::Unchecked(handle, problem) => Some(Guard {
            _handle: handle.unwrap_or_default(),
            problem: Some(problem),
        }),
    }
}

#[cfg(not(windows))]
pub fn claim_named(_name: &str, _wait: Duration) -> Option<Guard> {
    Some(Guard::none())
}

/// Whether `image` (a running process's path) is the executable whose final
/// path, lowercased, is `exe`.
#[cfg(windows)]
fn same_file(image: &str, exe: &str) -> bool {
    canonical(Path::new(image))
        .display()
        .to_string()
        .to_lowercase()
        == exe
}

/// Whether the running host has a window, including one hidden in the tray,
/// found by its title and the running executable. With `answers`, only one
/// that answers now. With `show`, it is restored and focused.
#[cfg(windows)]
fn running_window(show: bool, answers: bool) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, WPARAM};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
        IsWindow, SendMessageTimeoutW, SetForegroundWindow, ShowWindow, SMTO_ABORTIFHUNG,
        SMTO_BLOCK, SW_RESTORE, SW_SHOW, WM_NULL,
    };

    struct Search {
        exe: String,
        show: bool,
        answers: bool,
        normal_bar: bool,
        found: bool,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        let search = &mut *(data.0 as *mut Search);
        let mut title = [0u16; 64];
        let length = GetWindowTextW(hwnd, &mut title) as usize;
        if String::from_utf16_lossy(&title[..length]) != "EternalMonitor" {
            return true.into();
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return true.into();
        }
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true.into();
        };
        let mut path = vec![0u16; 32_768];
        let mut size = path.len() as u32;
        let same = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut size,
        )
        .is_ok()
            && same_file(
                &String::from_utf16_lossy(&path[..size as usize]),
                &search.exe,
            );
        // Windows calls it an answer too when the window goes meanwhile.
        let answers = || {
            let flags = SMTO_BLOCK | SMTO_ABORTIFHUNG;
            let wait = EXIT_STEP.as_millis() as u32;
            SendMessageTimeoutW(hwnd, WM_NULL, WPARAM(0), LPARAM(0), flags, wait, None).0 != 0
                && IsWindow(hwnd).as_bool()
        };
        if !same || (search.answers && !answers()) {
            let _ = CloseHandle(process);
            return true.into();
        }
        search.found = true;
        if search.normal_bar {
            crate::gui::ask_for_the_normal_bar(hwnd);
        }
        if !search.show {
            let _ = CloseHandle(process);
            return false.into();
        }
        // The window's own thread restores it and asks to be activated, so
        // the running host needs the right to come to the front. Windows
        // gives it to the launch the user just started; pass it on. Without
        // that right (a launch from a background task) the window is only
        // restored and its taskbar button flashes. The handle stays open
        // through the grant: an open handle keeps the verified process's id
        // from being reused by another process meanwhile.
        let _ = AllowSetForegroundWindow(pid);
        let _ = CloseHandle(process);
        let _ = ShowWindow(
            hwnd,
            if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        // This launch has no log of its own: it must not touch the running
        // host's session log.
        if SetForegroundWindow(hwnd).as_bool() {
            eprintln!("Brought the running EternalMonitor window (process {pid}) to the front");
        } else {
            eprintln!("Windows kept another window in front of EternalMonitor (process {pid})");
        }
        false.into()
    }

    // A host Windows started at sign-in listens for this, so it keeps its
    // window up instead of sending it to the taskbar.
    if let Some(name) = install_name("show").filter(|_| show) {
        use windows::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};
        if let Ok(event) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &name) } {
            unsafe {
                let _ = SetEvent(event);
                let _ = CloseHandle(event);
            }
        }
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    // Compared by final path: a second launch through a junction or short
    // name must still find the first window.
    let mut search = Search {
        exe: canonical(&exe).display().to_string().to_lowercase(),
        show,
        answers,
        normal_bar: crate::gui::normal_title_bar_asked_for(std::env::args()),
        found: false,
    };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize));
    }
    search.found
}

#[cfg(not(windows))]
fn running_window(_show: bool, _answers: bool) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_the_install_and_its_settings() {
        let exe = Path::new(r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe");
        let data = Path::new(r"C:\Users\A\AppData\Roaming\EternalMonitor");
        let name = mutex_name(exe, data);
        assert!(name.starts_with(r"Local\EternalMonitor-"), "{name}");
        assert_eq!(
            name,
            mutex_name(
                Path::new(r"c:\program files\eternalmonitor\EternalMonitor-host.exe"),
                data
            ),
            "Windows paths ignore case"
        );
        assert_ne!(
            name,
            mutex_name(exe, Path::new(r"D:\test\appdata\EternalMonitor"))
        );
        assert_ne!(
            name,
            mutex_name(Path::new(r"D:\other\EternalMonitor-host.exe"), data)
        );
    }

    /// A later launch's show request reaches only its own install's host,
    /// under a name of its own beside the mutex.
    #[test]
    fn the_show_request_is_named_for_the_install() {
        let data = Path::new(r"C:\Users\A\AppData\Roaming\EternalMonitor");
        let installed = mutex_name(
            Path::new(r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe"),
            data,
        );
        let other = mutex_name(Path::new(r"D:\other\EternalMonitor-host.exe"), data);
        let event = beside(&installed, "show");
        assert_eq!(event, format!("{installed}-show"));
        assert_ne!(event, installed);
        assert_ne!(event, beside(&other, "show"));
    }

    /// Aliases of one install and settings folder reach one key.
    #[test]
    fn aliases_of_the_same_install_share_a_key() {
        let dir = std::env::temp_dir().join(format!("eternal-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("install")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let exe = dir.join("install").join("EternalMonitor-host.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let link = dir.join("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("install"), &link).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(dir.join("install"))
            .output()
            .unwrap()
            .status
            .success());
        let key = |exe: &Path, data: &Path| mutex_name(&canonical(exe), &canonical(data));
        let real = key(&exe, &dir.join("data"));
        assert_eq!(
            real,
            key(&link.join("EternalMonitor-host.exe"), &dir.join("data")),
            "through a link"
        );
        assert_eq!(
            real,
            key(&exe, &dir.join("install").join("..").join("data")),
            "with .."
        );
        #[cfg(windows)]
        {
            let verbatim = format!(r"\\?\{}", exe.display());
            assert_eq!(
                real,
                key(Path::new(&verbatim), &dir.join("data")),
                "\\\\?\\ prefix"
            );
        }
        assert_ne!(
            real,
            key(&exe, &dir.join("install")),
            "another settings folder"
        );
        #[cfg(windows)]
        let _ = std::process::Command::new("cmd")
            .args(["/c", "rmdir"])
            .arg(&link)
            .status();
        #[cfg(unix)]
        let _ = std::fs::remove_file(&link);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Windows' mutex as a script: each `create` takes the next answer, and
    /// `wait` says whether the owner let go.
    #[derive(Default)]
    struct Fake {
        creates: Vec<Result<Option<(u32, bool)>, String>>,
        released: bool,
        calls: usize,
        waited: Option<Duration>,
        closed: Vec<u32>,
    }

    impl NamedMutex for Fake {
        type Handle = u32;
        fn create(&mut self) -> Result<Option<(u32, bool)>, String> {
            self.calls += 1;
            let next = self.creates.len().min(self.calls) - 1;
            self.creates[next].clone()
        }
        fn wait(&mut self, _handle: &u32, timeout: Duration) -> Result<bool, String> {
            self.waited = Some(timeout);
            Ok(self.released)
        }
        fn close(&mut self, handle: u32) {
            self.closed.push(handle);
        }
    }

    fn fake(creates: Vec<Result<Option<(u32, bool)>, String>>) -> Fake {
        Fake {
            creates,
            ..Fake::default()
        }
    }

    /// A host elevated with another account's password made a mutex this
    /// launch may not open: an ordinary launch looks for that host's window
    /// at once, instead of starting a second one.
    #[test]
    fn a_mutex_this_launch_may_not_open_means_a_host_is_running() {
        use std::time::Instant;
        let mut mutex = fake(vec![Ok(None)]);
        let started = Instant::now();
        assert_eq!(claim(&mut mutex, Duration::ZERO), Claim::Running);
        assert_eq!(mutex.calls, 1);
        assert!(started.elapsed() < DENIED_RETRY);
    }

    /// A restart copy keeps trying until its deadline, then exits with its
    /// "still closing" message; it never runs beside that host.
    #[test]
    fn a_restart_copy_that_may_not_open_the_mutex_gives_up_at_its_deadline() {
        use std::time::Instant;
        let mut mutex = fake(vec![Ok(None)]);
        let started = Instant::now();
        assert_eq!(
            claim(&mut mutex, Duration::from_millis(600)),
            Claim::Running
        );
        assert!(started.elapsed() >= Duration::from_millis(600));
        assert!(mutex.calls >= 3, "{} tries", mutex.calls);
    }

    /// Once the elevated host exits, the restart copy creates the mutex, or
    /// opens it and waits out the rest of its time for whoever holds it now.
    #[test]
    fn a_restart_copy_takes_the_mutex_once_it_may_open_it() {
        let mut mutex = fake(vec![Ok(None), Ok(None), Ok(Some((7, false)))]);
        assert_eq!(claim(&mut mutex, Duration::from_secs(20)), Claim::Owned(7));
        assert_eq!(mutex.waited, None);

        let mut mutex = fake(vec![Ok(None), Ok(Some((8, true)))]);
        mutex.released = true;
        assert_eq!(claim(&mut mutex, Duration::from_secs(20)), Claim::Owned(8));
        assert_eq!(
            mutex.waited,
            Some(Duration::from_secs(20) - DENIED_RETRY),
            "waits out the rest of its time"
        );
    }

    /// What a launch does while another host owns the mutex until
    /// `released`, and has a window from `window` on that answers from
    /// `answers` on: whether it becomes the host, and how long it waited.
    fn launched(
        released: Option<Duration>,
        window: Option<Duration>,
        answers: Option<Duration>,
    ) -> (bool, Duration) {
        let now = std::cell::Cell::new(Duration::ZERO);
        let since = |at: Option<Duration>| at.is_some_and(|at| now.get() >= at);
        let guard = launch(
            |wait| {
                now.set(now.get() + wait);
                since(released).then_some(())
            },
            |must_answer| since(window) && (!must_answer || since(answers)),
            || false,
            || -> Option<()> { panic!("a sign for a host that isn't closing") },
        );
        (guard.is_some(), now.get())
    }

    /// What a launch does while a host closes until `closed`; another launch
    /// takes its place with `next`, which has a window 1 s later. Whether it
    /// becomes the host, how long it waited, and when its sign came and went.
    fn launched_while_closing(
        closed: Duration,
        next: bool,
        free: bool,
    ) -> (bool, Duration, Vec<Duration>) {
        struct Sign<'a>(&'a dyn Fn());
        impl Drop for Sign<'_> {
            fn drop(&mut self) {
                (self.0)();
            }
        }
        let now = std::cell::Cell::new(Duration::ZERO);
        let seen = std::cell::RefCell::new(Vec::new());
        let note = || seen.borrow_mut().push(now.get());
        let guard = launch(
            |wait| {
                now.set(now.get() + wait);
                (now.get() >= closed && !next).then_some(())
            },
            |_| now.get() >= closed + Duration::from_secs(1),
            || now.get() < closed,
            || {
                free.then(|| {
                    note();
                    Sign(&note)
                })
            },
        );
        let waited = now.get();
        (guard.is_some(), waited, seen.take())
    }

    /// The second start of a running EternalMonitor shows its window at once.
    #[test]
    fn a_launch_shows_the_running_window_at_once() {
        let at_once = Some(Duration::ZERO);
        assert_eq!(launched(None, at_once, at_once), (false, Duration::ZERO));
        assert_eq!(launched(at_once, None, None), (true, Duration::ZERO));
    }

    /// A host that crashed or quit owns the mutex a moment longer, with no
    /// window, or with one that no longer answers: the launch waits and
    /// starts.
    #[test]
    fn a_launch_just_after_a_crash_starts_the_app() {
        let gone = Duration::from_secs(1);
        assert_eq!(launched(Some(gone), None, None), (true, gone));
        assert_eq!(
            launched(Some(gone), Some(Duration::ZERO), None),
            (true, gone)
        );
    }

    /// A host still starting has no window yet: it is shown once it has one.
    /// One that never has, or never answers, ends the wait after 3 s.
    #[test]
    fn a_launch_does_not_wait_for_ever() {
        let soon = Some(Duration::from_millis(700));
        assert_eq!(
            launched(None, soon, soon),
            (false, Duration::from_millis(700))
        );
        assert_eq!(launched(None, None, None), (false, EXIT_WAIT));
        assert_eq!(launched(None, soon, None), (false, EXIT_WAIT));
    }

    /// A host that is closing holds the mutex for as long as Windows takes
    /// with the virtual display. The launch starts once it is gone.
    #[test]
    fn a_launch_waits_for_a_host_that_is_closing() {
        for (closed, sign) in [(1.5, false), (14.0, true), (40.0, true)] {
            let closed = Duration::from_secs_f64(closed);
            let shown = if sign {
                vec![SIGN_AFTER, closed]
            } else {
                vec![]
            };
            let seen = launched_while_closing(closed, false, true);
            assert_eq!(seen, (true, closed, shown));
        }
        let never = launched_while_closing(Duration::MAX, false, true);
        assert_eq!(never, (false, CLOSING_WAIT, vec![SIGN_AFTER, CLOSING_WAIT]));
    }

    /// Clicked again and again: one launch has the sign, and the others end.
    #[test]
    fn a_launch_leaves_the_opening_to_the_one_with_the_sign() {
        let closed = Duration::from_secs(14);
        let seen = launched_while_closing(closed, false, false);
        assert_eq!(seen, (false, SIGN_AFTER, vec![]));
    }

    /// One that Windows started at sign-in can be first. Its window is shown
    /// then, however long the old host took.
    #[test]
    fn a_launch_shows_the_window_of_the_one_that_was_faster() {
        let closed = Duration::from_secs(14);
        let seen = launched_while_closing(closed, true, true);
        let shown = closed + Duration::from_secs(1);
        assert_eq!(seen, (false, shown, vec![SIGN_AFTER, closed]));
    }

    /// #117's outcomes for a mutex this launch may open.
    #[test]
    fn an_openable_mutex_keeps_its_outcomes() {
        assert_eq!(
            claim(&mut fake(vec![Ok(Some((1, false)))]), Duration::ZERO),
            Claim::Owned(1)
        );
        let mut running = fake(vec![Ok(Some((2, true)))]);
        assert_eq!(claim(&mut running, Duration::ZERO), Claim::Running);
        assert_eq!(running.closed, vec![2]);
        assert_eq!(running.waited, Some(Duration::ZERO), "only a look");
        let mut still = fake(vec![Ok(Some((3, true)))]);
        assert_eq!(claim(&mut still, Duration::from_millis(50)), Claim::Running);
        assert_eq!(still.closed, vec![3]);
        assert_eq!(
            claim(&mut fake(vec![Err("no".into())]), Duration::ZERO),
            Claim::Unchecked(None, "no".into()),
            "a failed check never refuses the launch"
        );
    }

    /// The real mutex: an empty DACL (not a null one, which admits
    /// everyone) refuses this process as another account's elevated host
    /// would.
    #[cfg(windows)]
    #[test]
    fn a_real_mutex_this_launch_may_not_open_means_a_host_is_running() {
        use std::time::Instant;
        use windows::core::HSTRING;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::{
            InitializeAcl, InitializeSecurityDescriptor, SetSecurityDescriptorDacl, ACL,
            ACL_REVISION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
        };
        use windows::Win32::System::Threading::CreateMutexW;

        let name = format!(r"Local\EternalMonitor-test-denied-{}", std::process::id());
        let mut acl = ACL::default();
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let pointer = PSECURITY_DESCRIPTOR(&mut descriptor as *mut _ as *mut _);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: pointer.0,
            bInheritHandle: false.into(),
        };
        let first = unsafe {
            // Revision 1; a present DACL with no entries grants nobody access.
            InitializeAcl(&mut acl, std::mem::size_of::<ACL>() as u32, ACL_REVISION).unwrap();
            InitializeSecurityDescriptor(pointer, 1).unwrap();
            SetSecurityDescriptorDacl(pointer, true, Some(&acl as *const ACL), false).unwrap();
            CreateMutexW(Some(&attributes), false, &HSTRING::from(name.as_str())).unwrap()
        };
        assert!(
            claim_named(&name, Duration::ZERO).is_none(),
            "an ordinary launch"
        );
        let started = Instant::now();
        assert!(
            claim_named(&name, Duration::from_millis(400)).is_none(),
            "a restart copy at its deadline"
        );
        assert!(started.elapsed() >= Duration::from_millis(400));

        // The elevated host exits while a restart copy waits.
        let raw = first.0 as isize;
        let exit = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut _));
            }
        });
        let copy = claim_named(&name, Duration::from_secs(20)).expect("the copy runs");
        assert!(copy.problem.is_none(), "{:?}", copy.problem);
        exit.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_second_host_from_the_same_install_is_refused() {
        let name = format!(r"Local\EternalMonitor-test-{}", std::process::id());
        let first = claim_named(&name, Duration::ZERO).expect("first");
        // Windows lets the thread that owns a mutex take it again.
        let second = std::thread::scope(|scope| {
            let second = scope.spawn(|| claim_named(&name, Duration::ZERO).is_none());
            second.join().unwrap()
        });
        assert!(second, "second");
        drop(first);
        // Windows frees the name with its last handle; a later start succeeds.
        let mut guard = None;
        for _ in 0..20 {
            guard = claim_named(&name, Duration::ZERO);
            if guard.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(guard.is_some(), "after the first exits");
    }

    /// The old host is a thread here: Windows ties mutex ownership to the
    /// thread, and marks it abandoned when that thread ends, as when the
    /// old host's process ends.
    #[cfg(windows)]
    #[test]
    fn a_restart_copy_waits_for_the_old_host_and_a_manual_launch_never_does() {
        use std::sync::mpsc;
        use std::time::Instant;
        let name = format!(r"Local\EternalMonitor-test-wait-{}", std::process::id());
        let (owned, is_owned) = mpsc::channel();
        let (quit, quitting) = mpsc::channel::<()>();
        let old_name = name.clone();
        let old = std::thread::spawn(move || {
            let _guard = claim_named(&old_name, Duration::ZERO).expect("old");
            owned.send(()).unwrap();
            quitting.recv().unwrap();
        });
        is_owned.recv().unwrap();
        let started = Instant::now();
        assert!(
            claim_named(&name, Duration::ZERO).is_none(),
            "manual launch"
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(
            claim_named(&name, Duration::from_millis(200)).is_none(),
            "the old host still runs"
        );
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            quit.send(()).unwrap();
        });
        let started = Instant::now();
        let copy = claim_named(&name, Duration::from_secs(20)).expect("copy");
        assert!(copy.problem.is_none(), "{:?}", copy.problem);
        assert!(started.elapsed() >= Duration::from_millis(250));
        old.join().unwrap();
        release.join().unwrap();
        // Now the copy runs: a manual launch from another thread sees it.
        let probe = name.clone();
        assert!(
            std::thread::spawn(move || claim_named(&probe, Duration::ZERO).is_none())
                .join()
                .unwrap()
        );
    }
}
