//! The programs of a Mac, and opening things as Finder does.

use std::collections::HashSet;
use std::ffi::{c_void, OsStr, OsString};
use std::path::{Path, PathBuf};

use objc2::rc::{autoreleasepool, Retained};
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_foundation::{NSBundle, NSFileManager, NSString, NSURL};

use crate::deck::explorer::{Found, System};
use crate::deck::open::Target;
use crate::deck::png;

/// The side of an icon, for a phone's three pixels a point.
const ICON: u32 = 128;
/// Where macOS and people keep programs. Those in a folder in there count
/// too.
const PLACES: [&str; 2] = ["/Applications", "/System/Applications"];
const FINDER: &str = "/System/Library/CoreServices/Finder.app";

pub(super) struct Mac;

fn text(path: &Path) -> Retained<NSString> {
    NSString::from_str(&path.to_string_lossy())
}

/// The programs in `folder`, and in the folders in it.
fn programs_in(folder: &Path, deeper: usize, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|end| end == "app") {
            into.push(path);
        } else if deeper > 0 && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            programs_in(&path, deeper - 1, into);
        }
    }
}

/// None for something that is no program, or one nobody opens.
fn found(path: PathBuf) -> Option<Found<PathBuf>> {
    let bundle = NSBundle::bundleWithPath(&text(&path))?;
    let app = bundle.bundleIdentifier()?.to_string();
    let runs_unseen = bundle.objectForInfoDictionaryKey(&NSString::from_str("LSBackgroundOnly"));
    // A number or a word: 1, true, YES.
    let unseen = runs_unseen
        .and_then(|value| value.downcast::<NSString>().ok())
        .is_some_and(|value| value.boolValue());
    let name = NSFileManager::defaultManager().displayNameAtPath(&text(&path));
    let name = name.to_string();
    let name = name.strip_suffix(".app").unwrap_or(&name).to_string();
    (!unseen).then_some(Found {
        app,
        name,
        item: path,
    })
}

fn identifier(program: &NSURL) -> Option<String> {
    let bundle = NSBundle::bundleWithURL(program)?;
    Some(bundle.bundleIdentifier()?.to_string())
}

fn url(file: &OsStr) -> Option<Retained<NSURL>> {
    let words = NSString::from_str(file.to_str()?);
    if Path::new(file).is_absolute() {
        Some(NSURL::fileURLWithPath(&words))
    } else {
        NSURL::URLWithString(&words)
    }
}

impl System for Mac {
    type Item = PathBuf;

    fn within<T>(work: impl FnOnce() -> T) -> T {
        autoreleasepool(|_| work())
    }

    fn programs() -> Result<Vec<Found<PathBuf>>, String> {
        let mut paths = vec![PathBuf::from(FINDER)];
        for place in PLACES {
            programs_in(Path::new(place), 1, &mut paths);
        }
        if let Some(home) = std::env::home_dir() {
            programs_in(&home.join("Applications"), 1, &mut paths);
        }
        let mut known = HashSet::new();
        let programs = paths.into_iter().filter_map(found);
        Ok(programs
            .filter(|program| known.insert(program.app.clone()))
            .collect())
    }

    fn browser() -> Option<String> {
        let page = NSURL::URLWithString(&NSString::from_str("https://example.com"))?;
        identifier(&*NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&page)?)
    }

    fn icon(path: &PathBuf) -> Option<Vec<u8>> {
        autoreleasepool(|_| {
            let icon = NSWorkspace::sharedWorkspace().iconForFile(&text(path));
            let side = f64::from(ICON);
            let mut area = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: side,
                    height: side,
                },
            };
            // SAFETY: the area is valid for the call, and no hints are given.
            let image =
                unsafe { icon.CGImageForProposedRect_context_hints(&mut area, None, None) }?;
            let row = ICON as usize * 4;
            let mut pixels = vec![0u8; row * ICON as usize];
            let space = CGColorSpace::new_device_rgb();
            // SAFETY: `pixels` holds as many rows as it is said to, and
            // outlives the context, which is dropped before it is read.
            let context = unsafe {
                CGBitmapContextCreate(
                    pixels.as_mut_ptr().cast::<c_void>(),
                    ICON as usize,
                    ICON as usize,
                    8,
                    row,
                    space.as_deref(),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }?;
            CGContext::draw_image(
                Some(&context),
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: side,
                        height: side,
                    },
                },
                Some(&image),
            );
            CGContext::flush(Some(&context));
            drop(context);
            for pixel in pixels.as_chunks_mut::<4>().0 {
                let alpha = u32::from(pixel[3]);
                for value in &mut pixel[..3] {
                    // The colours were multiplied with it.
                    let plain = (u32::from(*value) * 255).checked_div(alpha);
                    *value = plain.unwrap_or(0).min(255) as u8;
                }
            }
            png(ICON, ICON, &pixels)
        })
    }

    /// Where they are, without looking inside: macOS would ask for that.
    fn place(place: &str) -> Option<PathBuf> {
        let name = match place {
            "downloads" => "Downloads",
            "documents" => "Documents",
            "pictures" => "Pictures",
            "desktop" => "Desktop",
            "music" => "Music",
            "videos" => "Movies",
            _ => return None,
        };
        Some(std::env::home_dir()?.join(name))
    }

    fn file(target: Target<'_>) -> Option<OsString> {
        let workspace = NSWorkspace::sharedWorkspace();
        match target {
            Target::Program(app) => {
                let program = NSString::from_str(app);
                let program = workspace.URLForApplicationWithBundleIdentifier(&program)?;
                Some(program.path()?.to_string().into())
            }
            // A program is a folder too, and would start. So would one that a
            // link leads to. Only links are followed: macOS could ask about
            // looking into someone's own folders.
            Target::Folder(path) => {
                let leads_to = if path.is_symlink() {
                    std::fs::canonicalize(&path).ok()?
                } else {
                    path.clone()
                };
                (path.is_absolute() && !workspace.isFilePackageAtPath(&text(&leads_to)))
                    .then(|| path.into_os_string())
            }
            Target::Web(address) => Some(address.into()),
        }
    }

    fn open(file: &OsStr) -> bool {
        url(file).is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
    }
}

#[cfg(test)]
mod tests {
    //! Programs made up in a folder of the test. None is started.
    use super::*;

    fn program(folder: &Path, name: &str, about: &str) -> PathBuf {
        let path = folder.join(name);
        std::fs::create_dir_all(path.join("Contents")).unwrap();
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
             <key>CFBundlePackageType</key><string>APPL</string>{about}</dict></plist>"
        );
        std::fs::write(path.join("Contents/Info.plist"), plist).unwrap();
        path
    }

    #[test]
    fn programs_are_found_by_what_they_are() {
        let folder = std::env::temp_dir().join(format!("em-programs-{}", std::process::id()));
        let id = |id: &str| format!("<key>CFBundleIdentifier</key><string>{id}</string>");
        let paint = program(&folder, "Paint.app", &id("com.example.paint"));
        program(&folder, "Set/Brushes.app", &id("com.example.brushes"));
        program(&folder, "One/Two/Deep.app", &id("com.example.deep"));
        program(&folder, "Nameless.app", "");
        let unseen = "<key>LSBackgroundOnly</key><string>1</string>";
        let helper = id("com.example.helper") + unseen;
        program(&folder, "Helper.app", &helper);
        std::fs::write(folder.join("Read me.txt"), "").unwrap();

        let mut paths = Vec::new();
        programs_in(&folder, 1, &mut paths);
        let mut found: Vec<_> = paths.into_iter().filter_map(found).collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        let found: Vec<_> = found
            .iter()
            .map(|f| (f.name.as_str(), f.app.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("Brushes", "com.example.brushes"),
                ("Paint", "com.example.paint")
            ]
        );
        // As a folder it would start.
        assert_eq!(Mac::file(Target::Folder(paint)), None);
        assert_eq!(
            Mac::file(Target::Folder(folder.clone())),
            Some(folder.clone().into_os_string())
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_folder_and_a_page_are_told_apart() {
        let folder = url(OsStr::new("/tmp/A folder")).unwrap();
        assert!(folder.isFileURL());
        let page = url(OsStr::new("https://example.com/a?b=c")).unwrap();
        assert!(!page.isFileURL());
    }

    #[test]
    fn an_icon_is_a_square_picture() {
        let icon = Mac::icon(&PathBuf::from(FINDER)).unwrap();
        let mut picture = png::Decoder::new(std::io::Cursor::new(icon))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; picture.output_buffer_size().unwrap()];
        let size = picture.next_frame(&mut pixels).unwrap();
        assert_eq!((size.width, size.height), (ICON, ICON));
        assert!(pixels.iter().any(|value| *value != 0));
    }

    #[test]
    fn a_link_to_a_program_is_no_folder() {
        let folder = std::env::temp_dir().join(format!("em-links-{}", std::process::id()));
        let paint = program(&folder, "Paint.app", "");
        let things = folder.join("Things");
        std::fs::create_dir_all(&things).unwrap();
        let link = |name: &str, to: &Path| {
            let link = folder.join(name);
            std::os::unix::fs::symlink(to, &link).unwrap();
            link
        };
        let (starts, opens) = (link("A", &paint), link("B", &things));
        let file = |path: &Path| Mac::file(Target::Folder(path.into()));
        let found = [&paint, &starts, &link("C", &starts), &things, &opens].map(|path| file(path));
        std::fs::remove_dir_all(&folder).unwrap();
        let wanted = [None, None, None, Some(things.into()), Some(opens.into())];
        assert_eq!(found, wanted);
    }
}
