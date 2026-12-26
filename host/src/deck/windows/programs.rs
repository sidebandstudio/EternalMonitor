use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use windows::core::{w, Interface, HSTRING, PWSTR};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IBindCtx, COINIT_APARTMENTTHREADED,
    COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_MOUSE};
use windows::Win32::UI::Shell::{
    AssocQueryStringW, BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_Desktop, FOLDERID_Documents,
    FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, IEnumShellItems,
    IShellItem, IShellItemImageFactory, SHGetKnownFolderItem, SHGetKnownFolderPath, ShellExecuteW,
    ASSOCF_NONE, ASSOCSTR, ASSOCSTR_APPID, ASSOCSTR_PROGID, KF_FLAG_DEFAULT, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY, SW_SHOWNORMAL};

use crate::deck::explorer::{Found, System};
use crate::deck::open::Target;
use crate::deck::png;

/// The side of an icon, for a phone's three pixels a point.
const ICON: i32 = 128;
/// What an entry of the Start menu ends in that is only something to read.
const PAPERS: [&str; 6] = [".url", ".htm", ".html", ".chm", ".txt", ".pdf"];

/// The programs of the Start menu.
pub(super) struct Windows;

/// `path` as nothing but a folder: without the end, Windows would rather
/// open a `Tools.bat` beside `Tools`.
pub(super) fn as_folder(path: &Path) -> OsString {
    path.join("").into_os_string()
}

/// The programs with the shell's own item for each.
fn items() -> windows::core::Result<Vec<Found<IShellItem>>> {
    let mut found = Vec::new();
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
                found.push(Found { app, name, item });
            }
        }
    }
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
    let says = |what: ASSOCSTR| {
        let mut text = [0u16; 512];
        let mut len = text.len() as u32;
        let (page, open) = (w!("https"), w!("open"));
        let to = PWSTR(text.as_mut_ptr());
        let found = unsafe { AssocQueryStringW(ASSOCF_NONE, what, page, open, to, &mut len) };
        let len = (len as usize).saturating_sub(1).min(text.len());
        found
            .is_ok()
            .then(|| String::from_utf16_lossy(&text[..len]))
    };
    says(ASSOCSTR_APPID).or_else(|| app_in(&says(ASSOCSTR_PROGID)?).map(String::from))
}

/// Firefox names itself only in the name of what it opens, as in
/// "FirefoxURL-308046B0AF4A39CB".
pub(super) fn app_in(kind: &str) -> Option<&str> {
    let (_, app) = kind.rsplit_once('-')?;
    (!app.is_empty()).then_some(app)
}

/// Windows brings forward only what a program opens that is in front itself,
/// or that just had input, and the finger was on another device. So this one
/// gets a mouse that didn't move.
fn come_forward() {
    let still = INPUT {
        r#type: INPUT_MOUSE,
        ..Default::default()
    };
    unsafe {
        SendInput(&[still], size_of::<INPUT>() as i32);
        // Refused when it didn't help: the program then waits in the taskbar.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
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

impl System for Windows {
    type Item = IShellItem;

    /// The shell wants an apartment with one thread.
    fn within<T>(work: impl FnOnce() -> T) -> T {
        unsafe {
            let entered = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let result = work();
            if entered.is_ok() {
                CoUninitialize();
            }
            result
        }
    }

    fn programs() -> Result<Vec<Found<IShellItem>>, String> {
        items().map_err(|error| error.to_string())
    }

    fn browser() -> Option<String> {
        opens_web_pages()
    }

    fn icon(item: &IShellItem) -> Option<Vec<u8>> {
        icon(item)
    }

    fn place(place: &str) -> Option<PathBuf> {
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

    fn file(target: Target<'_>) -> Option<OsString> {
        Some(match target {
            Target::Program(app) => format!("shell:AppsFolder\\{app}").into(),
            Target::Folder(path) => as_folder(&path),
            Target::Web(address) => address.into(),
        })
    }

    fn open(file: &OsStr) -> bool {
        let file = HSTRING::from(file);
        come_forward();
        let code =
            unsafe { ShellExecuteW(None, w!("open"), &file, None, None, SW_SHOWNORMAL).0 as isize };
        code > 32
    }
}
