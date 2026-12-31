//! What plays, as `playerctl` tells of the programs that speak MPRIS.
//!
//! A cover is read only from a file in the user's cache, where players keep
//! the ones they show. Nothing is downloaded, and no name of a title can
//! point at another file.

use rustix::fs::{openat2, Mode, OFlags, ResolveFlags, CWD};
use std::cell::Cell;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gdk_pixbuf::{prelude::*, Colorspace, Pixbuf, PixbufLoader};
use gio::glib;

use super::Ran;
use crate::deck::music::{Order, Player, Playing};
use crate::deck::source::{say, Picture, Words};

/// A cover's width and height on a button, as on Windows.
const COVER: u32 = 160;
/// A larger file is no cover.
const MOST_BYTES: u64 = 4 * 1024 * 1024;
/// Nor is a larger picture, so that none takes much memory to read.
const MOST_SIDE: u32 = 3000;
/// Nor one much longer than wide, which would be large once scaled.
const MOST_RATIO: u32 = 4;
/// The fields apart, the names last. A title holds this character only if
/// somebody put it there.
const FORMAT: &str = "{{status}}\u{1f}{{mpris:artUrl}}\u{1f}{{artist}}\u{1f}{{title}}";

/// Where players keep the covers they show.
pub(super) fn caches() -> Vec<PathBuf> {
    vec![glib::user_cache_dir()]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Yes,
    /// `playerctl` isn't installed.
    Missing,
    /// It is, and couldn't say what plays.
    Unreadable,
}

pub(super) struct Media<R> {
    playerctl: R,
    reach: Reach,
    caches: Vec<PathBuf>,
    cover: Option<Cover>,
}

/// Cache decoding only. Players can replace a file without changing its URL.
struct Cover {
    url: String,
    version: FileVersion,
    picture: Option<Arc<Picture>>,
}

impl<R: FnMut(&[&str]) -> Ran> Media<R> {
    /// `playerctl` runs it with these arguments.
    pub fn new(playerctl: R, caches: Vec<PathBuf>) -> Self {
        Self {
            playerctl,
            reach: Reach::Yes,
            caches,
            cover: None,
        }
    }

    fn cover_of(&mut self, url: &str) -> Option<Arc<Picture>> {
        let Some((file, version)) = open_cover(url, &self.caches) else {
            self.cover = None;
            return None;
        };
        if let Some(cover) = &self.cover {
            if cover.url == url && cover.version == version {
                return cover.picture.clone();
            }
        }
        let picture = decode_cover(file).map(Picture::new);
        self.cover = Some(Cover {
            url: url.to_owned(),
            version,
            picture: picture.clone(),
        });
        picture
    }
}

/// What `playerctl` says when there is nothing that plays.
fn nothing(said: &str) -> bool {
    said.contains("No players found") || said.contains("No player could handle this command")
}

impl<R: FnMut(&[&str]) -> Ran> Player for Media<R> {
    fn playing(&mut self) -> Option<Playing> {
        let out = match (self.playerctl)(&["metadata", "--format", FORMAT]) {
            Ran::Out(out) => out,
            ran => {
                self.reach = match ran {
                    Ran::Missing => Reach::Missing,
                    Ran::Failed(said) if nothing(&said) => Reach::Yes,
                    _ => Reach::Unreadable,
                };
                self.cover = None;
                return None;
            }
        };
        self.reach = Reach::Yes;
        let out = out.strip_suffix('\n').unwrap_or(&out);
        let fields: Vec<&str> = out.split('\u{1f}').collect();
        let plays = fields[0] == "Playing";
        let &[_, url, artist, title] = fields.as_slice() else {
            // A name holds the separator, so nothing is where it should be.
            self.cover = None;
            return Some(Playing {
                plays,
                ..Playing::default()
            });
        };
        Some(Playing {
            title: title.into(),
            artist: artist.into(),
            plays,
            cover: self.cover_of(url),
        })
    }

    fn order(&mut self, order: Order) -> Option<bool> {
        let verb = match order {
            Order::PlayOrPause => "play-pause",
            Order::Next => "next",
            Order::Back => "previous",
        };
        Some(match (self.playerctl)(&[verb]) {
            Ran::Out(_) => true,
            Ran::Missing => {
                self.reach = Reach::Missing;
                false
            }
            Ran::Failed(reason) => {
                if reason.contains("bus") || reason.contains("connection") {
                    self.reach = Reach::Unreadable;
                }
                false
            }
        })
    }

    fn blocked(&self) -> Option<Words> {
        (self.reach != Reach::Yes).then(|| say("Unavailable"))
    }
}

/// The cover at `url` as a square PNG, if it is a small picture in one of
/// `caches`.
#[cfg(test)]
fn read_cover(url: &str, caches: &[PathBuf]) -> Option<Vec<u8>> {
    decode_cover(open_cover(url, caches)?.0)
}

/// The file a `file:` address names on this computer. GIO would mount a web
/// address as well, so only these are taken.
fn local(url: &str) -> Option<PathBuf> {
    if !url.starts_with("file:///") {
        return None;
    }
    match glib::filename_from_uri(url) {
        Ok((path, None)) => Some(path),
        _ => None,
    }
}

#[derive(PartialEq, Eq)]
struct FileVersion {
    device: u64,
    inode: u64,
    changed: (i64, i64),
    length: u64,
}

fn open_cover(url: &str, caches: &[PathBuf]) -> Option<(File, FileVersion)> {
    let path = local(url)?;
    caches.iter().find_map(|cache| in_cache(&path, cache))
}

/// Only open a normal file below this directory. Resolve every component
/// relative to the pinned directory in one kernel operation. If the kernel
/// cannot enforce it, keep the track title without artwork.
fn in_cache(path: &Path, cache: &Path) -> Option<(File, FileVersion)> {
    let relative = path.strip_prefix(cache).ok()?;
    if relative.starts_with("thumbnails")
        || !relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    let root = cache.canonicalize().ok()?;
    if let Ok(previews) = root.join("thumbnails").canonicalize() {
        if root.join(relative).starts_with(previews) {
            return None;
        }
    }
    let directory = openat2(
        CWD,
        &root,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .ok()?;
    let file = File::from(
        openat2(
            directory,
            relative,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
        .ok()?,
    );
    let about = file.metadata().ok()?;
    if !about.is_file() || about.nlink() != 1 || about.len() > MOST_BYTES {
        return None;
    }
    Some((
        file,
        FileVersion {
            device: about.dev(),
            inode: about.ino(),
            changed: (about.ctime(), about.ctime_nsec()),
            length: about.len(),
        },
    ))
}

fn decode_cover(file: File) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MOST_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MOST_BYTES {
        return None;
    }
    cover_png(&bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Png,
    Jpeg,
}

/// The kind of picture and its width and height, from its first bytes. None
/// for any other kind, so that no other decoder reads a cover.
fn measure(bytes: &[u8]) -> Option<(Kind, u32, u32)> {
    let be16 = |at: usize| {
        let two = bytes.get(at..at + 2)?;
        Some(u32::from(u16::from_be_bytes(two.try_into().ok()?)))
    };
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if bytes.get(12..16)? != b"IHDR" {
            return None;
        }
        let be32 = |at: usize| {
            let four = bytes.get(at..at + 4)?;
            Some(u32::from_be_bytes(four.try_into().ok()?))
        };
        return Some((Kind::Png, be32(16)?, be32(20)?));
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    // Segments up to the frame, which has the size.
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        while *bytes.get(at)? == 0xff {
            at += 1;
        }
        let marker = bytes[at];
        at += 1;
        match marker {
            0x01 | 0xd0..=0xd7 => continue,
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Some((Kind::Jpeg, be16(at + 5)?, be16(at + 3)?));
            }
            0xd9 | 0xda => return None,
            _ => {}
        }
        let length = be16(at)? as usize;
        if length < 2 {
            return None;
        }
        at += length;
    }
}

/// The middle of the picture, `COVER` wide and high.
fn cover_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let (kind, width, height) = measure(bytes)?;
    let fits = |side: u32| (1..=MOST_SIDE).contains(&side);
    let (shorter, longer) = (width.min(height), width.max(height));
    if !fits(width) || !fits(height) || longer > shorter * MOST_RATIO {
        return None;
    }
    let scaled = |side: u32| (side * COVER).div_ceil(shorter) as i32;
    let format = match kind {
        Kind::Png => "png",
        Kind::Jpeg => "jpeg",
    };
    let loader = PixbufLoader::with_type(format).ok()?;
    // The decoder reads the size for itself. A picture that says another one
    // isn't read any further.
    let size = (width as i32, height as i32);
    let told = Rc::new(Cell::new(None));
    let tell = Rc::clone(&told);
    loader.connect_size_prepared(move |_, width, height| tell.set(Some((width, height))));
    loader.set_size(scaled(width), scaled(height));
    let mut read = true;
    for chunk in bytes.chunks(4096) {
        if told.get().is_some_and(|told| told != size) {
            break;
        }
        if loader.write(chunk).is_err() {
            // That closed it.
            read = false;
            break;
        }
    }
    read = read && loader.close().is_ok();
    if !read || told.get() != Some(size) {
        return None;
    }
    let image = loader.pixbuf()?;
    let side = COVER as i32;
    let (w, h) = (image.width(), image.height());
    if w < side || h < side {
        return None;
    }
    let square = Pixbuf::new(Colorspace::Rgb, true, 8, side, side)?;
    square.fill(0);
    image.copy_area((w - side) / 2, (h - side) / 2, side, side, &square, 0, 0);
    square.save_to_bufferv("png", &[]).ok()
}

#[cfg(test)]
mod tests {
    //! `playerctl` is a fake here. Covers are read from a folder of the test.
    use std::cell::RefCell;
    use std::os::unix::ffi::OsStrExt;

    use serde_json::Value;

    use super::*;
    use crate::deck::music::Music;
    use crate::deck::source::{Do, Look, Now, Part, Press, Source};

    struct Fake {
        metadata: Ran,
        order: Ran,
        /// What it was asked, the first argument of each.
        asked: Vec<String>,
    }

    type Shared = Rc<RefCell<Fake>>;

    fn fake(metadata: Ran, order: Ran) -> Shared {
        Rc::new(RefCell::new(Fake {
            metadata,
            order,
            asked: Vec::new(),
        }))
    }

    fn music(fake: &Shared, caches: Vec<PathBuf>) -> Music<Media<impl FnMut(&[&str]) -> Ran>> {
        let fake = Rc::clone(fake);
        let playerctl = move |args: &[&str]| {
            let mut fake = fake.borrow_mut();
            fake.asked.push(args[0].to_owned());
            match args[0] {
                "metadata" => fake.metadata.clone(),
                _ => fake.order.clone(),
            }
        };
        Music::new(Media::new(playerctl, caches))
    }

    fn action(what: &str) -> Do {
        Do::new("music", what, Value::Null)
    }

    fn now(music: &mut impl Source, what: &str) -> Now {
        music.face(&action(what)).now
    }

    fn press(music: &mut impl Source, what: &str) -> Result<(), Words> {
        music.press(&action(what), &Press::on(Part::Middle))
    }

    fn out(fields: [&str; 4]) -> Ran {
        Ran::Out(format!("{}\n", fields.join("\u{1f}")))
    }

    fn unavailable() -> Now {
        Now::new(Look::Gone, say("Unavailable"))
    }

    #[test]
    fn without_playerctl_nothing_is_said_or_ordered() {
        let fake = fake(Ran::Missing, Ran::Out(String::new()));
        let mut music = music(&fake, Vec::new());
        music.refresh();
        for what in ["player", "play", "next", "back"] {
            assert_eq!(now(&mut music, what), unavailable(), "{what}");
        }
        let offers = music.offers().remove(0).offers;
        assert!(offers.iter().all(|offer| offer.face.now == unavailable()));
        assert_eq!(press(&mut music, "player"), Err(say("Unavailable")));
        assert_eq!(fake.borrow().asked, ["metadata"]);
        // Installed meanwhile.
        fake.borrow_mut().metadata = out(["Paused", "", "", ""]);
        music.refresh();
        assert_eq!(now(&mut music, "player").says, Some(say("Paused")));
        assert_eq!(press(&mut music, "player"), Ok(()));
        assert_eq!(fake.borrow().asked, ["metadata", "metadata", "play-pause"]);
    }

    #[test]
    fn nothing_plays_only_when_playerctl_says_so() {
        for said in [
            "No players found\n",
            "No player could handle this command\n",
        ] {
            let fake = fake(Ran::Failed(said.into()), Ran::Failed(said.into()));
            let mut music = music(&fake, Vec::new());
            music.refresh();
            let player = now(&mut music, "player");
            assert_eq!(player.says, Some(say("Nothing is playing")), "{said}");
            assert_eq!(player.look, Look::Plain);
            let pressed = press(&mut music, "play");
            assert_eq!(pressed, Err(say("The program that plays didn't do it.")));
            assert_eq!(fake.borrow().asked, ["metadata", "play-pause"]);
        }
        // Without a session bus it can neither read nor order anything.
        let said = "Could not connect to the session bus\n";
        let fake = fake(Ran::Failed(said.into()), Ran::Out(String::new()));
        let mut music = music(&fake, Vec::new());
        music.refresh();
        assert_eq!(now(&mut music, "player"), unavailable());
        assert_eq!(press(&mut music, "next"), Err(say("Unavailable")));
        assert_eq!(fake.borrow().asked, ["metadata"]);
    }

    #[test]
    fn an_order_that_fails_says_so() {
        let fake = fake(out(["Playing", "", "", "Song"]), Ran::Failed("".into()));
        let mut music = music(&fake, Vec::new());
        music.refresh();
        let failed = Err(say("The program that plays didn't do it."));
        assert_eq!(press(&mut music, "next"), failed);
        // Removed since the last look: what it shows is no longer true.
        fake.borrow_mut().order = Ran::Missing;
        assert_eq!(press(&mut music, "back"), Err(say("Unavailable")));
        assert_eq!(now(&mut music, "player"), unavailable());
        assert_eq!(press(&mut music, "back"), Err(say("Unavailable")));
        assert_eq!(fake.borrow().asked, ["metadata", "next", "previous"]);
    }

    #[test]
    fn a_name_never_takes_the_place_of_another_field() {
        let fake = fake(
            out(["Playing", "", "Radiohead", "Weird Fishes"]),
            Ran::Missing,
        );
        let mut music = music(&fake, Vec::new());
        music.refresh();
        let player = now(&mut music, "player");
        assert_eq!(player.says, Some(Words::Name("Weird Fishes".into())));
        assert_eq!(player.more, Some(Words::Name("Radiohead".into())));
        assert_eq!(player.look, Look::On);
        // A title of two lines stays one.
        fake.borrow_mut().metadata = out(["Paused", "", "", "one\ntwo"]);
        music.refresh();
        let player = now(&mut music, "player");
        assert_eq!(player.says, Some(Words::Name("one\ntwo".into())));
        assert_eq!(player.look, Look::Plain);
        // One with the separator says nothing, and names no cover.
        let title = "x\u{1f}file:///etc/passwd";
        fake.borrow_mut().metadata = out(["Playing", "", "Someone", title]);
        music.refresh();
        let player = now(&mut music, "player");
        assert_eq!(player.says, Some(say("Playing")));
        assert_eq!((player.more, player.picture), (None, None));
    }

    /// A folder of its own for each test, gone at its end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let id = format!("em-covers-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(id);
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn url(path: &Path) -> String {
        gio::File::for_path(path).uri().to_string()
    }

    fn picture(width: u32, height: u32) -> Vec<u8> {
        let pixels = vec![200; (width * height * 4) as usize];
        crate::deck::png(width, height, &pixels).unwrap()
    }

    fn size(png: &[u8]) -> (u32, u32) {
        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let info = decoder.read_info().unwrap();
        (info.info().width, info.info().height)
    }

    #[test]
    fn a_cover_is_read_only_from_the_cache() {
        let root = Folder::new("cache");
        let cache = root.0.join("cache");
        let cover = picture(320, 200);
        let inside = root.file("cache/vlc/art/a cover.png", &cover);
        let outside = root.file("elsewhere/secret.png", &cover);
        let link = cache.join("vlc/link.png");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let thumbnail = root.file("cache/thumbnails/large/0123.png", &cover);
        let big = root.file("cache/big.png", &cover);
        std::fs::File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(MOST_BYTES + 1)
            .unwrap();
        let pipe = cache.join("pipe.png");
        let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let caches = [cache.clone()];

        let read = read_cover(&url(&inside), &caches).unwrap();
        assert_eq!(size(&read), (COVER, COVER));
        for path in [&outside, &link, &thumbnail, &big, &pipe, &cache] {
            assert_eq!(read_cover(&url(path), &caches), None, "{path:?}");
        }
        let elsewhere = url(&inside).replacen("file:///", "file://example.com/", 1);
        for url in [
            elsewhere.as_str(),
            "https://example.com/a.png",
            "/etc/hostname",
            "file:///etc/hostname",
            "",
        ] {
            assert_eq!(read_cover(url, &caches), None, "{url}");
        }
        // A path that walks out of the cache is followed to where it ends.
        let walks = format!("{}/../elsewhere/secret.png", url(&cache));
        assert_eq!(read_cover(&walks, &caches), None);

        let fake = fake(
            out(["Playing", url(&inside).as_str(), "", "Song"]),
            Ran::Missing,
        );
        let mut music = music(&fake, vec![cache.clone()]);
        music.refresh();
        let shown = now(&mut music, "player").picture.unwrap();
        assert_eq!(size(&shown.png), (COVER, COVER));
        fake.borrow_mut().metadata = out(["Playing", url(&outside).as_str(), "", "Song"]);
        music.refresh();
        assert_eq!(now(&mut music, "player").picture, None);
    }

    #[test]
    fn no_preview_alias_or_linked_directory_can_supply_a_cover() {
        let root = Folder::new("aliases");
        let cache = root.0.join("cache");
        let image = picture(24, 24);
        let personal = root.file("cache/previews/a.png", &image);
        let outside = root.file("elsewhere/a.png", &image);
        std::os::unix::fs::symlink(cache.join("previews"), cache.join("thumbnails")).unwrap();
        std::os::unix::fs::symlink(outside.parent().unwrap(), cache.join("linked")).unwrap();
        let hard = cache.join("copy.png");
        std::fs::hard_link(&outside, &hard).unwrap();
        for path in [
            personal,
            cache.join("thumbnails/a.png"),
            cache.join("linked/a.png"),
            hard,
        ] {
            assert_eq!(
                read_cover(&url(&path), std::slice::from_ref(&cache)),
                None,
                "{path:?}"
            );
        }
    }

    #[test]
    fn a_player_can_replace_or_write_its_cover_late() {
        let root = Folder::new("late");
        let cache = root.0.join("cache");
        let path = cache.join("cover.png");
        let fake = fake(out(["Playing", &url(&path), "", "Song"]), Ran::Missing);
        let mut music = music(&fake, vec![cache]);
        music.refresh();
        assert!(now(&mut music, "player").picture.is_none());
        root.file("cache/cover.png", &picture(32, 32));
        music.refresh();
        assert!(now(&mut music, "player").picture.is_some());
        root.file("cache/cover.png", b"writing file");
        music.refresh();
        assert!(now(&mut music, "player").picture.is_none());
        root.file("cache/cover.png", &picture(64, 64));
        music.refresh();
        assert!(now(&mut music, "player").picture.is_some());
    }

    /// The header of a PNG that says it is this large.
    fn png_saying(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = picture(8, 8);
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        bytes
    }

    /// A JPEG up to its frame: a JFIF segment first, then `frame`.
    fn jpeg_saying(frame: u8, width: u16, height: u16) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0, 0, 16];
        bytes.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        bytes.extend_from_slice(&[0xff, 0xff, frame, 0, 17, 8]);
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&[3; 10]);
        bytes
    }

    #[test]
    fn only_small_pngs_and_jpegs_are_decoded() {
        assert_eq!(measure(&png_saying(640, 480)), Some((Kind::Png, 640, 480)));
        assert_eq!(
            measure(&jpeg_saying(0xc0, 640, 480)),
            Some((Kind::Jpeg, 640, 480))
        );
        assert_eq!(
            measure(&jpeg_saying(0xc2, 300, 301)),
            Some((Kind::Jpeg, 300, 301))
        );
        // A table isn't a frame, and nothing is read past the scan.
        assert_eq!(measure(&jpeg_saying(0xc4, 640, 480)), None);
        assert_eq!(measure(&jpeg_saying(0xda, 640, 480)), None);
        // The width ends the 30th byte.
        let jpeg = jpeg_saying(0xc0, 640, 480);
        for cut in 0..30 {
            assert_eq!(measure(&jpeg[..cut]), None, "{cut}");
        }
        let mut short = jpeg.clone();
        short[5] = 1;
        assert_eq!(measure(&short), None);
        let others: [&[u8]; 4] = [b"GIF89a\x10\0\x10\0", b"<svg/>", b"RIFF\0\0\0\0WEBP", b""];
        for other in others {
            assert_eq!(measure(other), None);
            assert_eq!(cover_png(other), None);
        }
        for (width, height) in [
            (MOST_SIDE + 1, 500),
            (500, 30_000),
            (0, 500),
            (1000, 200),
            (u32::MAX, u32::MAX),
        ] {
            assert_eq!(
                cover_png(&png_saying(width, height)),
                None,
                "{width}x{height}"
            );
        }
        assert_eq!(cover_png(&jpeg_saying(0xc0, 65_535, 1000)), None);

        // What it says of itself has to be true.
        assert_eq!(cover_png(&png_saying(320, 320)), None);
        for (width, height) in [(160, 160), (400, 300), (300, 1200)] {
            assert_eq!(
                size(&cover_png(&picture(width, height)).unwrap()),
                (COVER, COVER)
            );
        }
        let image = Pixbuf::new(Colorspace::Rgb, false, 8, 640, 360).unwrap();
        image.fill(0x3366_99ff);
        let jpeg = image.save_to_bufferv("jpeg", &[]).unwrap();
        assert_eq!(measure(&jpeg), Some((Kind::Jpeg, 640, 360)));
        assert_eq!(size(&cover_png(&jpeg).unwrap()), (COVER, COVER));
    }
}
