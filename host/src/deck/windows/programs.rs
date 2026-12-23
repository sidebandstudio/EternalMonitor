use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use windows::core::{w, Interface, Result, HSTRING, PWSTR};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IBindCtx, COINIT_APARTMENTTHREADED,
    COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::{
    AssocQueryStringW, BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_Desktop, FOLDERID_Documents,
    FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, IEnumShellItems,
    IShellItem, IShellItemImageFactory, SHGetKnownFolderItem, SHGetKnownFolderPath, ShellExecuteW,
    ASSOCF_NONE, ASSOCSTR_APPID, KF_FLAG_DEFAULT, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::deck::open::{Program, Shell, Target};
use crate::deck::png;
use crate::deck::source::Picture;

/// The side of an icon, for a phone's three pixels a point.
const ICON: i32 = 128;
/// A program installed meanwhile shows up in a list opened this much later.
const FRESH: Duration = Duration::from_secs(60);
/// The first page waits this long for the names of the programs.
const NAMES: Duration = Duration::from_secs(5);
/// How long a press waits to hear whether Windows opened something. The next
/// one waits for it.
const OPENS: Duration = Duration::from_secs(1);
/// What an entry of the Start menu ends in that is only something to read.
const PAPERS: [&str; 6] = [".url", ".htm", ".html", ".chm", ".txt", ".pdf"];

#[derive(Default)]
struct List {
    programs: Arc<Vec<Program>>,
    browser: Option<String>,
    named: bool,
    searching: bool,
    looked: Option<Instant>,
}

/// The programs of the Start menu, listed on a thread of their own: their
/// icons take a few seconds.
pub(super) struct Explorer {
    list: Arc<(Mutex<List>, Condvar)>,
    /// What Windows is still busy opening. Pressed again, it isn't opened a
    /// second time.
    opening: Arc<Mutex<HashSet<HSTRING>>>,
}

/// `path` as nothing but a folder: without the end, Windows would rather
/// open a `Tools.bat` beside `Tools`.
pub(super) fn as_folder(path: &Path) -> OsString {
    path.join("").into_os_string()
}

impl Explorer {
    pub fn new() -> Self {
        let explorer = Self {
            list: Arc::default(),
            opening: Arc::default(),
        };
        explorer.search();
        explorer
    }

    /// Lists the programs again, unless that was a moment ago.
    fn search(&self) {
        let mut list = self.list.0.lock();
        let recent = list.looked.is_some_and(|at| at.elapsed() < FRESH);
        if list.searching || recent {
            return;
        }
        list.searching = true;
        drop(list);
        let into = Arc::clone(&self.list);
        std::thread::spawn(move || {
            if let Err(error) = in_apartment(|| look(&into)) {
                tracing::warn!(%error, "Could not list the programs");
            }
            let mut list = into.0.lock();
            list.named = true;
            list.searching = false;
            list.looked = Some(Instant::now());
            into.1.notify_all();
        });
    }
}

/// The shell wants an apartment with one thread.
fn in_apartment<T>(work: impl FnOnce() -> T) -> T {
    unsafe {
        let entered = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let result = work();
        if entered.is_ok() {
            CoUninitialize();
        }
        result
    }
}

fn look(into: &(Mutex<List>, Condvar)) -> Result<()> {
    let found = items()?;
    let before = Arc::clone(&into.0.lock().programs);
    let mut programs: Vec<_> = found
        .iter()
        .map(|(app, name, _)| Program {
            app: app.clone(),
            name: name.clone(),
            icon: before
                .iter()
                .find(|program| program.app == *app)
                .and_then(|program| program.icon.clone()),
        })
        .collect();
    let browser = opens_web_pages();
    {
        let mut list = into.0.lock();
        list.programs = Arc::new(programs.clone());
        list.browser = browser;
        list.named = true;
        into.1.notify_all();
    }
    for (program, (.., item)) in programs.iter_mut().zip(&found) {
        if program.icon.is_none() {
            program.icon = icon(item).map(Picture::new);
        }
    }
    into.0.lock().programs = Arc::new(programs);
    Ok(())
}

/// The programs by name: their id, their name and the shell's own item.
fn items() -> Result<Vec<(String, String, IShellItem)>> {
    let mut found: Vec<(String, String, IShellItem)> = Vec::new();
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)?;
        loop {
            let mut next = [None];
            let _ = items.Next(&mut next, None);
            let [Some(item)] = next else { break };
            let (Some(app), Some(name)) = (
                name_of(&item, SIGDN_PARENTRELATIVEPARSING),
                name_of(&item, SIGDN_NORMALDISPLAY),
            ) else {
                continue;
            };
            // Links to websites, manuals and removers lie among the programs.
            let file = app.to_lowercase();
            let noise = app.contains("://")
                || PAPERS.iter().any(|end| file.ends_with(end))
                || name.to_lowercase().contains("uninstall");
            if !noise {
                found.push((app, name, item));
            }
        }
    }
    found.sort_by_cached_key(|(_, name, _)| name.to_lowercase());
    Ok(found)
}

unsafe fn taken(text: PWSTR) -> String {
    let owned = text.to_string().unwrap_or_default();
    CoTaskMemFree(Some(text.0.cast()));
    owned
}

unsafe fn name_of(item: &IShellItem, which: SIGDN) -> Option<String> {
    item.GetDisplayName(which)
        .ok()
        .map(|text| taken(text))
        .filter(|name| !name.is_empty())
}

fn opens_web_pages() -> Option<String> {
    let mut app = [0u16; 512];
    let mut len = app.len() as u32;
    let found = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_APPID,
            w!("https"),
            w!("open"),
            PWSTR(app.as_mut_ptr()),
            &mut len,
        )
    };
    let len = (len as usize).saturating_sub(1);
    found
        .is_ok()
        .then(|| String::from_utf16_lossy(&app[..len.min(512)]))
}

fn icon(item: &IShellItem) -> Option<Vec<u8>> {
    unsafe {
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let size = SIZE { cx: ICON, cy: ICON };
        let bitmap = factory.GetImage(size, SIIGBF_ICONONLY).ok()?;
        let pixels = pixels(bitmap);
        let _ = DeleteObject(bitmap);
        let (width, height, pixels) = pixels?;
        png(width, height, &pixels)
    }
}

/// The bitmap as RGBA, top row first.
unsafe fn pixels(bitmap: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut about = BITMAP::default();
    let read = GetObjectW(
        bitmap,
        size_of::<BITMAP>() as i32,
        Some(std::ptr::from_mut(&mut about).cast()),
    );
    let (width, height) = (about.bmWidth, about.bmHeight);
    if read == 0 || !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let screen = GetDC(None);
    let rows = GetDIBits(
        screen,
        bitmap,
        0,
        height as u32,
        Some(pixels.as_mut_ptr().cast()),
        &mut info,
        DIB_RGB_COLORS,
    );
    ReleaseDC(None, screen);
    (rows == height).then_some(())?;
    // An old icon has no transparency at all, and says so with zeros.
    let (pixels4, _) = pixels.as_chunks_mut::<4>();
    let opaque = pixels4.iter().all(|pixel| pixel[3] == 0);
    for pixel in pixels4 {
        let alpha = if opaque { 255 } else { pixel[3] };
        // The shell multiplied the colours with it.
        let plain = |value: u8| match alpha {
            0 => 0,
            alpha => (u32::from(value) * 255 / u32::from(alpha)).min(255) as u8,
        };
        let [b, g, r, _] = *pixel;
        *pixel = [plain(r), plain(g), plain(b), alpha];
    }
    Some((width as u32, height as u32, pixels))
}

impl Shell for Explorer {
    fn programs(&mut self) -> (Arc<Vec<Program>>, bool) {
        let list = self.list.0.lock();
        (Arc::clone(&list.programs), list.searching)
    }

    fn look_again(&mut self) {
        self.search();
    }

    fn browser(&mut self) -> Option<String> {
        let mut list = self.list.0.lock();
        let until = Instant::now() + NAMES;
        while !list.named && !self.list.1.wait_until(&mut list, until).timed_out() {}
        list.browser.clone()
    }

    fn place(&self, place: &str) -> Option<PathBuf> {
        let folder = match place {
            "downloads" => FOLDERID_Downloads,
            "documents" => FOLDERID_Documents,
            "pictures" => FOLDERID_Pictures,
            "desktop" => FOLDERID_Desktop,
            "music" => FOLDERID_Music,
            "videos" => FOLDERID_Videos,
            _ => return None,
        };
        let path = unsafe { SHGetKnownFolderPath(&folder, KF_FLAG_DEFAULT, None).ok()? };
        Some(PathBuf::from(unsafe { taken(path) }))
    }

    fn open(&mut self, target: Target<'_>) -> bool {
        let file = match target {
            Target::Program(app) => HSTRING::from(format!("shell:AppsFolder\\{app}")),
            Target::Folder(path) => HSTRING::from(as_folder(&path).as_os_str()),
            Target::Web(address) => HSTRING::from(address),
        };
        if !self.opening.lock().insert(file.clone()) {
            return true;
        }
        // Its own thread: a slow program must not hold up the next press.
        let (tell, told) = mpsc::channel();
        let opening = Arc::clone(&self.opening);
        std::thread::spawn(move || {
            let code = in_apartment(|| unsafe {
                ShellExecuteW(None, w!("open"), &file, None, None, SW_SHOWNORMAL).0 as isize
            });
            if code <= 32 {
                tracing::warn!(code, "Windows did not open what a button asked for");
            }
            opening.lock().remove(&file);
            let _ = tell.send(code > 32);
        });
        // No answer yet is no failure.
        told.recv_timeout(OPENS).unwrap_or(true)
    }
}
