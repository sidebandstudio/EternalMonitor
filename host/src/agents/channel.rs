//! Between the helper an agent starts and the open app: a named pipe on
//! Windows, a socket file elsewhere. Only the same user can open it, and
//! nobody over the network. One request and one answer per connection, each
//! a line of JSON.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{oneshot, Semaphore};
use tracing::debug;

use super::bridge::Asked;
use super::{Agents, Answer, ANSWERED_WITHIN};

/// A request comes at once, or never.
const ASKED_WITHIN: Duration = Duration::from_secs(5);
/// The window answers in time by itself. This is for one that is stuck.
const STUCK_AFTER: Duration = ANSWERED_WITHIN.saturating_add(Duration::from_secs(3));
/// The helper reads its answer and leaves.
const LEAVES_WITHIN: Duration = Duration::from_secs(2);
const LONGEST: u64 = 128 * 1024;
const AT_ONCE: usize = 64;

const NOT_OPEN: &str = "EternalMonitor isn't open on this computer, or its switch for AI agents is off. The person can open it and look under Settings, Use with your AI agent.";
const NO_ANSWER: &str = "EternalMonitor didn't answer. What it hadn't begun, it won't do any more. Call get_status to see how the screen is now.";

/// It has no `Debug`, so that no log can show the key.
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub key: String,
    /// `None` only says that the agent is there.
    pub tool: Option<String>,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Said {
    Ok(Value),
    Error(String),
}

/// The record and the local socket share a directory. The Mac pattern
/// launcher discards its test pairings, but an editor starts the registered
/// helper independently, with the user's normal Dev settings directory.
pub fn profile() -> Option<(PathBuf, String)> {
    let folder = crate::settings::app_data_dir()?;
    #[cfg(all(target_os = "macos", feature = "developer", feature = "test-hooks"))]
    let folder = match std::env::var_os("ETERNAL_DEV_AGENT_HOME") {
        None => folder,
        Some(base) => {
            use std::os::unix::fs::DirBuilderExt;
            let dir = PathBuf::from(base).join(crate::build_identity::NAME);
            if !dir.is_absolute() {
                return None;
            }
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .ok()?;
            dir
        }
    };
    let place = place_for(&std::env::current_exe().ok()?, &folder)?;
    Some((folder, place))
}

pub(crate) fn place_for(program: &Path, settings: &Path) -> Option<String> {
    use crate::single_instance::{canonical, mutex_name};
    let name = mutex_name(&canonical(program), &canonical(settings));
    name.rsplit('-').next().map(str::to_owned)
}

/// An editor launched from a terminal can inherit APPDATA while one
/// launched from Finder does not. The saved channel identifies which
/// directory the Mac Dev host used. Pick it before sending the key.
pub(super) fn registered_address(place: &str) -> Option<PathBuf> {
    #[cfg(all(target_os = "macos", feature = "developer", feature = "test-hooks"))]
    {
        let program = std::env::current_exe().ok()?;
        let normal = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .map(|home| {
                home.join("Library/Application Support")
                    .join(crate::build_identity::NAME)
            });
        normal
            .into_iter()
            .chain(crate::settings::app_data_dir())
            .find(|dir| place_for(&program, dir).as_deref() == Some(place))
            .map(|dir| address(&dir, place))
    }
    #[cfg(not(all(target_os = "macos", feature = "developer", feature = "test-hooks")))]
    crate::settings::app_data_dir().map(|dir| address(&dir, place))
}

#[cfg(windows)]
pub fn address(_dir: &Path, place: &str) -> PathBuf {
    format!(r"\\.\pipe\EternalMonitor-agents-{place}").into()
}

#[cfg(not(windows))]
pub fn address(dir: &Path, place: &str) -> PathBuf {
    // The whole path has to stay under 104 characters, also for a user with a
    // long name.
    dir.join(format!("ai-{place:.8}.sock"))
}

/// The open channel. It closes when this is dropped.
pub struct Listening {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn listen(agents: Arc<Agents>, address: PathBuf) -> io::Result<Listening> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut door = {
        let _inside = runtime.enter();
        Door::open(address)?
    };
    let (stop, stopped) = oneshot::channel::<()>();
    let places = Arc::new(Semaphore::new(AT_ONCE));
    let thread = std::thread::Builder::new()
        .name("ai-agents".into())
        .spawn(move || {
            let answers = async {
                loop {
                    let Ok(place) = Arc::clone(&places).acquire_owned().await else {
                        return;
                    };
                    match door.next().await {
                        Ok(stream) => {
                            let agents = Arc::clone(&agents);
                            tokio::spawn(async move {
                                if let Err(error) = serve(stream, &agents).await {
                                    debug!(%error, "An AI agent's request broke off");
                                }
                                drop(place);
                            });
                        }
                        Err(error) => {
                            debug!(%error, "The channel for AI agents took no request");
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                    }
                }
            };
            // Whoever stops it waits for this thread: nothing may hold it.
            runtime.block_on(async {
                tokio::select! {
                    _ = stopped => {}
                    () = answers => {}
                }
            });
        })?;
    Ok(Listening {
        stop: Some(stop),
        thread: Some(thread),
    })
}

async fn serve(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    agents: &Agents,
) -> io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut line = Vec::new();
    let mut limited = (&mut stream).take(LONGEST);
    let read = limited.read_until(b'\n', &mut line);
    tokio::time::timeout(ASKED_WITHIN, read).await??;
    let until = tokio::time::Instant::now() + STUCK_AFTER;
    let request: Request = serde_json::from_slice(&line)?;
    let answer = match agents.request(&request) {
        Err(why) => Err(why),
        Ok(None) => Ok(Value::Null),
        Ok(Some(answer)) => tokio::select! {
            answer = tokio::time::timeout_at(until, answer) => match answer {
                Ok(Ok(answer)) => answer,
                // Switched off or disconnected meanwhile, or the window is
                // stuck.
                _ => Err(NO_ANSWER.into()),
            },
            // The helper says nothing more, so it has gone. With this the
            // window sees that nobody waits any more.
            _ = stream.read_u8() => return Ok(()),
        },
    };
    let mut said = serde_json::to_vec(&match answer {
        Ok(value) => Said::Ok(value),
        Err(why) => Said::Error(why),
    })?;
    said.push(b'\n');
    stream.write_all(&said).await?;
    stream.flush().await?;
    // Closing a pipe can take away what wasn't read yet: the helper closes
    // its end first.
    let _ = tokio::time::timeout(LEAVES_WITHIN, stream.read_u8()).await;
    Ok(())
}

/// Asks the open app. The error is for the agent.
pub fn ask(address: &Path, request: &Request, asked: &Asked) -> Answer {
    let stream = match connect(address) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("EternalMonitor: {error}");
            return Err(NOT_OPEN.into());
        }
    };
    match exchange(stream, request, asked) {
        Ok(Said::Ok(value)) => Ok(value),
        Ok(Said::Error(why)) => Err(why),
        Err(error) => {
            eprintln!("EternalMonitor: {error}");
            Err(NO_ANSWER.into())
        }
    }
}

/// Closing the stream, at the latest when this returns, tells the app that
/// nobody waits any more.
fn exchange(
    mut stream: impl io::Read + io::Write + Waits,
    request: &Request,
    asked: &Asked,
) -> io::Result<Said> {
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()?;
    line.clear();
    let mut part = [0; 4096];
    while line.last() != Some(&b'\n') {
        if asked.cancelled() || asked.at.elapsed() > STUCK_AFTER {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if stream.has_more()? {
            match stream.read(&mut part)? {
                0 => break,
                read => line.extend(&part[..read]),
            }
        }
    }
    Ok(serde_json::from_slice(&line)?)
}

trait Waits {
    /// Waits a moment at most. True when a read returns at once.
    fn has_more(&self) -> io::Result<bool>;
}
const MOMENT: Duration = Duration::from_millis(20);

#[cfg(unix)]
use unix::{connect, Door};
#[cfg(windows)]
use windows_pipe::{connect, Door};

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use tokio::net::{UnixListener, UnixStream};

    pub struct Door {
        listener: UnixListener,
        address: PathBuf,
        file: (u64, u64),
    }

    impl Door {
        pub fn open(address: PathBuf) -> io::Result<Self> {
            let old = std::fs::symlink_metadata(&address);
            if old.is_ok_and(|old| old.file_type().is_socket()) {
                // Another copy of the app answers there.
                if std::os::unix::net::UnixStream::connect(&address).is_ok() {
                    return Err(io::ErrorKind::AddrInUse.into());
                }
                // Left by an app that crashed.
                std::fs::remove_file(&address)?;
            }
            let listener = UnixListener::bind(&address)?;
            std::fs::set_permissions(&address, std::fs::Permissions::from_mode(0o600))?;
            let file = which(&address)?;
            Ok(Self {
                listener,
                address,
                file,
            })
        }

        pub async fn next(&mut self) -> io::Result<UnixStream> {
            let (stream, _) = self.listener.accept().await?;
            // The file lets in nobody else. This also holds before its
            // permissions were set.
            if stream.peer_cred()?.uid() != own_user() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(stream)
        }
    }

    impl Drop for Door {
        fn drop(&mut self) {
            // Another copy's stays.
            if which(&self.address).is_ok_and(|file| file == self.file) {
                let _ = std::fs::remove_file(&self.address);
            }
        }
    }

    fn which(address: &Path) -> io::Result<(u64, u64)> {
        let file = std::fs::symlink_metadata(address)?;
        Ok((file.dev(), file.ino()))
    }

    pub fn connect(address: &Path) -> io::Result<std::os::unix::net::UnixStream> {
        if std::fs::symlink_metadata(address)?.uid() != own_user() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        std::os::unix::net::UnixStream::connect(address)
    }

    impl Waits for std::os::unix::net::UnixStream {
        fn has_more(&self) -> io::Result<bool> {
            use std::os::fd::AsRawFd;
            let mut end = libc::pollfd {
                fd: self.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            match unsafe { libc::poll(&mut end, 1, MOMENT.as_millis() as i32) } {
                -1 => match io::Error::last_os_error() {
                    error if error.kind() == io::ErrorKind::Interrupted => Ok(false),
                    error => Err(error),
                },
                ready => Ok(ready > 0),
            }
        }
    }

    fn own_user() -> u32 {
        unsafe { libc::geteuid() }
    }
}

#[cfg(windows)]
mod windows_pipe {
    use super::*;
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, LocalFree, BOOL, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows::Win32::System::Pipes::{GetNamedPipeServerProcessId, PeekNamedPipe};
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
    const ERROR_PIPE_BUSY: i32 = 231;

    pub struct Door {
        address: PathBuf,
        rights: Rights,
        waiting: NamedPipeServer,
    }

    impl Door {
        pub fn open(address: PathBuf) -> io::Result<Self> {
            let rights = Rights::only_this_user()?;
            let waiting = rights.pipe(&address, true)?;
            Ok(Self {
                address,
                rights,
                waiting,
            })
        }

        pub async fn next(&mut self) -> io::Result<NamedPipeServer> {
            self.waiting.connect().await?;
            let next = self.rights.pipe(&self.address, false)?;
            Ok(std::mem::replace(&mut self.waiting, next))
        }
    }

    /// Who may open the pipe.
    struct Rights(PSECURITY_DESCRIPTOR);
    // Only read after it was made.
    unsafe impl Send for Rights {}

    impl Rights {
        /// This user, but no program with fewer rights than usual.
        fn only_this_user() -> io::Result<Self> {
            let rules = HSTRING::from(format!("D:P(A;;GA;;;{})S:(ML;;NW;;;ME)", own_user()?));
            let mut made = PSECURITY_DESCRIPTOR::default();
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    &rules,
                    SDDL_REVISION_1,
                    &mut made,
                    None,
                )
            }?;
            Ok(Self(made))
        }

        /// `first`: fails if another program already has a pipe of this name.
        fn pipe(&self, address: &Path, first: bool) -> io::Result<NamedPipeServer> {
            let mut attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0 .0,
                bInheritHandle: BOOL(0),
            };
            unsafe {
                ServerOptions::new()
                    .first_pipe_instance(first)
                    .reject_remote_clients(true)
                    .create_with_security_attributes_raw(
                        address,
                        (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
                    )
            }
        }
    }

    impl Drop for Rights {
        fn drop(&mut self) {
            unsafe {
                let _ = LocalFree(HLOCAL(self.0 .0));
            }
        }
    }

    fn own_user() -> io::Result<String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            // Aligned for TOKEN_USER, and longer than any user's.
            let mut buffer = [0u64; 32];
            let mut length = 0;
            let read = GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                std::mem::size_of_val(&buffer) as u32,
                &mut length,
            );
            let _ = CloseHandle(token);
            read?;
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let name = text.to_string();
            let _ = LocalFree(HLOCAL(text.0.cast()));
            name.map_err(io::Error::other)
        }
    }

    pub fn connect(address: &Path) -> io::Result<File> {
        let mut tries = 20;
        let pipe = loop {
            let opened = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(address);
            match opened {
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries > 0 => {
                    tries -= 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                opened => break opened?,
            }
        };
        if !is_this_app(&pipe)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "another program answers in the app's place",
            ));
        }
        Ok(pipe)
    }

    impl Waits for File {
        fn has_more(&self) -> io::Result<bool> {
            let mut there = 0;
            let pipe = HANDLE(self.as_raw_handle());
            unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut there), None) }?;
            if there == 0 {
                std::thread::sleep(MOMENT);
            }
            Ok(there > 0)
        }
    }

    /// Whether the other end is this program too.
    fn is_this_app(pipe: &File) -> io::Result<bool> {
        use crate::single_instance::canonical;
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        unsafe {
            let mut process = 0;
            GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut process)?;
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process)?;
            let read = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut length,
            );
            let _ = CloseHandle(process);
            read?;
        }
        let theirs = PathBuf::from(String::from_utf16_lossy(&path[..length as usize]));
        Ok(canonical(&theirs) == canonical(&std::env::current_exe()?))
    }
}
