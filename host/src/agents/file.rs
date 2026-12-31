//! Puts a file in the place of another, whole or not at all: this app's record
//! of the agents, and an agent's own settings, which the agent writes too.

use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Another program, a virus scanner say, can hold a file for a moment.
const HELD_FOR: Duration = Duration::from_secs(1);
const AGAIN: Duration = Duration::from_millis(50);
/// Long enough for a program that is writing a file to be done with it.
pub const HALF_WRITTEN: Duration = Duration::from_millis(100);

/// `text` for `path`. Who may read and write that stays as it is; a new file
/// is only this user's.
pub fn replace(path: &Path, text: &[u8]) -> std::io::Result<()> {
    let new = New::beside(path, text, Some(path))?;
    new.takes_the_place_of(path, || Ok(true)).map(drop)
}

/// What is in `path`. `None`: there is no such file.
pub fn look(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        read => read.map(Some),
    }
}

/// The same, as soon as another program lets this one.
pub fn read(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    patiently(|| look(path))
}

/// Tries again for a moment where another program can keep this one out.
fn patiently<T>(mut goes: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let started = Instant::now();
    loop {
        match goes() {
            Err(_) if cfg!(windows) && started.elapsed() < HELD_FOR => std::thread::sleep(AGAIN),
            result => return result,
        }
    }
}

/// A file that is written and on the disk, but not yet in its place. Its name
/// is its own, so nothing of anybody else's is lost. It goes if it isn't used.
pub struct New {
    path: PathBuf,
    text: Vec<u8>,
    /// Kept open: on Windows no other program can then keep it from being
    /// moved.
    file: std::fs::File,
}

impl New {
    /// In the folder of `path`. Who may read `like` may read it too; without
    /// that it is only this user's.
    pub fn beside(path: &Path, text: &[u8], like: Option<&Path>) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let name = super::new_key().map_err(std::io::Error::other)?;
        let mut new = path.as_os_str().to_owned();
        new.push(format!(".eternalmonitor-{}.tmp", &name[..12]));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, rights::NEEDED);
        let path = PathBuf::from(new);
        let mut new = Self {
            file: options.open(&path)?,
            path,
            text: text.to_vec(),
        };
        if let Some(like) = like.filter(|like| like.exists()) {
            #[cfg(unix)]
            new.file
                .set_permissions(std::fs::metadata(like)?.permissions())?;
            #[cfg(windows)]
            rights::copy(like, &new.file)?;
        }
        std::io::Write::write_all(&mut new.file, text)?;
        // Else a power cut can leave an empty file in the place of a good one.
        new.file.sync_all()?;
        Ok(new)
    }

    /// What others see as the time it was written.
    pub fn was_written(&self, at: std::time::SystemTime) -> std::io::Result<()> {
        self.file.set_modified(at)
    }

    /// Moves it to `path`, if `still` says yes right before. False if not.
    pub fn takes_the_place_of(
        self,
        path: &Path,
        still: impl Fn() -> std::io::Result<bool>,
    ) -> std::io::Result<bool> {
        patiently(|| Ok(still()? && std::fs::rename(&self.path, path).map(|()| true)?))
    }

    /// Moves it to `path`, where `was` is now. False if that has changed.
    ///
    /// Whoever had the file open then can still save into it, and nobody would
    /// ever see that. So what was there is looked at once more a moment later,
    /// and goes back if it has changed and is `whole`. Half a file never does:
    /// the rest of it would go where nobody looks.
    pub fn replaces(
        self,
        path: &Path,
        was: &[u8],
        whole: impl Fn(&[u8]) -> bool,
    ) -> std::io::Result<bool> {
        let Some(old) = patiently(|| self.swap(path, was))? else {
            return Ok(false);
        };
        let Some(saved) = old.saved_since(was, whole) else {
            return Ok(true);
        };
        // Unless it was saved there as well, which is newer.
        let ours = || Ok(look(path)?.as_ref() == Some(&self.text));
        let back = Self::beside(path, &saved, Some(path))
            .and_then(|back| back.takes_the_place_of(path, ours));
        match back {
            Ok(_) => Ok(false),
            Err(error) => {
                tracing::warn!(%error, "What an AI agent saved just now is lost");
                Ok(true)
            }
        }
    }

    /// Changes places with the file at `path`, which has to be `was`.
    #[cfg(target_os = "macos")]
    fn swap(&self, path: &Path, was: &[u8]) -> std::io::Result<Option<Old>> {
        use std::os::unix::ffi::OsStrExt;

        if look(path)?.as_deref() != Some(was) {
            return Ok(None);
        }
        let [from, to] = [&self.path, path].map(|path| {
            std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)
        });
        let (from, to) = (from?, to?);
        // SAFETY: both are strings that end with a zero and live until then.
        if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } == 0 {
            return Ok(Some(Old(std::fs::File::open(&self.path).ok())));
        }
        match std::io::Error::last_os_error() {
            error if error.kind() == ErrorKind::NotFound => Ok(None),
            // Not every disk can do that.
            _ => std::fs::rename(&self.path, path).map(|()| Some(Old(None))),
        }
    }

    /// Takes the place of the file at `path`, which has to be `was`.
    #[cfg(not(target_os = "macos"))]
    fn swap(&self, path: &Path, was: &[u8]) -> std::io::Result<Option<Old>> {
        let old = match std::fs::File::open(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            old => Old(Some(old?)),
        };
        if old.text()? != was {
            return Ok(None);
        }
        if std::fs::rename(&self.path, path).is_ok() {
            return Ok(Some(old));
        }
        // Not every disk lets a file go that this program has open.
        drop(old);
        if look(path)?.as_deref() != Some(was) {
            return Ok(None);
        }
        std::fs::rename(&self.path, path).map(|()| Some(Old(None)))
    }
}

/// The file that was there before, if it can still be read.
struct Old(Option<std::fs::File>);

impl Old {
    fn text(&self) -> std::io::Result<Vec<u8>> {
        let mut text = vec![];
        if let Some(mut file) = self.0.as_ref() {
            file.seek(SeekFrom::Start(0))?;
            file.read_to_end(&mut text)?;
        }
        Ok(text)
    }

    /// What somebody has written into it since it was `was`, if they are done
    /// within a second and it is `whole`.
    fn saved_since(&self, was: &[u8], whole: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
        self.0.as_ref()?;
        let mut last = was.to_vec();
        for _ in 0..10 {
            std::thread::sleep(HALF_WRITTEN);
            let now = self.text().ok()?;
            if now == was {
                return None;
            }
            if now == last && whole(&now) {
                return Some(now);
            }
            last = now;
        }
        tracing::warn!("What an AI agent is saving just now is lost");
        None
    }
}

impl Drop for New {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(windows)]
mod rights {
    use std::os::windows::io::AsRawHandle;

    use windows::core::HSTRING;
    use windows::Win32::Foundation::{LocalFree, GENERIC_WRITE, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, SetSecurityInfo, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        GetSecurityDescriptorControl, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows::Win32::Storage::FileSystem::{DELETE, READ_CONTROL, WRITE_DAC};

    /// While a file is open for deleting, no other program can open it in a
    /// way that keeps it from being moved or removed.
    pub const NEEDED: u32 = GENERIC_WRITE.0 | DELETE.0 | READ_CONTROL.0 | WRITE_DAC.0;

    /// Whoever may read and write `from` may do the same with `to`.
    pub fn copy(from: &std::path::Path, to: &std::fs::File) -> std::io::Result<()> {
        unsafe {
            let mut list = std::ptr::null_mut();
            let mut all = PSECURITY_DESCRIPTOR::default();
            GetNamedSecurityInfoW(
                &HSTRING::from(from),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut list),
                None,
                &mut all,
            )
            .ok()?;
            let (mut control, mut revision) = (0, 0);
            let copied =
                GetSecurityDescriptorControl(all, &mut control, &mut revision).and_then(|()| {
                    // Whether it also takes the folder's.
                    let folder = match control & SE_DACL_PROTECTED.0 {
                        0 => UNPROTECTED_DACL_SECURITY_INFORMATION,
                        _ => PROTECTED_DACL_SECURITY_INFORMATION,
                    };
                    let what = DACL_SECURITY_INFORMATION | folder;
                    let to = HANDLE(to.as_raw_handle());
                    let nobody = PSID::default();
                    SetSecurityInfo(to, SE_FILE_OBJECT, what, nobody, nobody, Some(list), None).ok()
                });
            let _ = LocalFree(HLOCAL(all.0));
            Ok(copied?)
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;

    /// The agent opens its file right after the first look, so that the first
    /// try can't move anything, and saves before the next.
    #[test]
    fn the_file_is_looked_at_before_every_try() {
        const READ_AND_WRITE: u32 = 3;
        let dir = std::env::temp_dir().join(format!("em-file-again-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings");
        std::fs::write(&file, "before").unwrap();
        let new = New::beside(&file, b"ours", Some(&file)).unwrap();
        let first = std::cell::Cell::new(true);
        std::thread::scope(|scope| {
            let swapped = new.takes_the_place_of(&file, || {
                let same = look(&file)?.as_deref() == Some(b"before");
                if first.replace(false) {
                    let mut open = std::fs::OpenOptions::new();
                    open.write(true).share_mode(READ_AND_WRITE);
                    let mut held = open.open(&file)?;
                    scope.spawn(move || {
                        std::thread::sleep(AGAIN / 2);
                        std::io::Write::write_all(&mut held, b"theirs").unwrap();
                    });
                }
                Ok(same)
            });
            assert!(!swapped.unwrap(), "it was saved since");
        });
        assert_eq!(std::fs::read(&file).unwrap(), b"theirs");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
