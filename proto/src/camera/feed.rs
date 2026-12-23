//! The memory in which the host hands finished pictures to the camera DLL
//! (`camera/`), which Windows' camera service loads.
//!
//! Two sections, so that each side writes only its own:
//!
//! ```text
//! pictures (host writes, DLL reads)
//! [0..4]    magic    u32
//! [4..8]    version  u32
//! [8..12]   seen_by  u32      the program that may see the pictures, 0 = none
//! [64 + 64 * size]            for each of SIZES:
//!   [+0]    newest   u64      number of the newest whole picture, 0 = none
//!   [+8]    times    u64 * 3  when each slot's picture was written, in ms
//! [4096..]  for each of SIZES, SLOTS pictures: NV12, BT.709, 16 to 235,
//!           no padding between rows
//!
//! wish (DLL writes, host reads)
//! [0..8]    asked_at u64      when a program last took a picture, in ms
//! [8..12]   size     u32      which of SIZES it takes
//! [12..16]  program  u32      that program's process id
//! ```
//!
//! Windows' camera service serves everybody on the PC, and tells the DLL which
//! program opened the camera. The DLL passes that on, the host looks up whose
//! program it is, and the DLL shows pictures only to the one the host lets see
//! them.
//!
//! Picture `n` is in slot `n % SLOTS`. The host writes the slot first and
//! `newest` last. A reader copies the slot of `newest` and looks again: while
//! fewer than `SLOTS - 1` pictures came since, nobody wrote to that slot.
//!
//! Times are milliseconds since Windows started (`GetTickCount64`), which every
//! process sees alike and nobody can set.

use std::ptr::NonNull;
use std::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};

/// The camera's class id in Windows, which the installer registers.
pub const CLASS_ID: u128 = 0x2f1d86a4_93c5_4b0e_8f27_c46a5e0b7d13;
/// The camera's name in every program's list. Windows adds its own words.
pub const CAMERA_NAME: &str = "EternalMonitor";

/// The camera attribute with the SID of the user it was made for. The service
/// passes it to the DLL, which then knows whose pictures to show.
pub const USER_ATTRIBUTE: u128 = 0x6b0c9a51_7de2_4f38_b9d4_13e85f2a60c7;

/// What a program can choose, best first. Browsers take the last by default.
pub const SIZES: [Size; 3] = [
    Size::new(1920, 1080),
    Size::new(1280, 720),
    Size::new(640, 480),
];
pub const FRAMES_PER_SECOND: u32 = 30;
pub const SLOTS: u64 = 3;

pub const MAGIC: u32 = 0x4D43_4D45;
/// Counts up when the layout changes. A DLL that is still in use while the app
/// is updated then shows the still picture.
pub const VERSION: u32 = 2;

/// A picture older than this is not shown: the still picture is.
pub const STALE_AFTER_MS: u64 = 1000;

const SIZE_HEADERS_AT: usize = 64;
const SIZE_HEADER: usize = 64;
const PICTURES_AT: usize = 4096;
const SEEN_BY_AT: usize = 8;
/// How large the wish section is.
pub const WISH_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// Bytes of one NV12 picture.
    pub const fn bytes(self) -> usize {
        self.width as usize * self.height as usize * 3 / 2
    }
}

/// How large the pictures section is.
pub const fn feed_bytes() -> usize {
    let mut bytes = PICTURES_AT;
    let mut size = 0;
    while size < SIZES.len() {
        bytes += SIZES[size].bytes() * SLOTS as usize;
        size += 1;
    }
    bytes
}

/// Where the picture with this number is.
const fn picture_at(size: usize, number: u64) -> usize {
    let mut at = PICTURES_AT;
    let mut before = 0;
    while before < size {
        at += SIZES[before].bytes() * SLOTS as usize;
        before += 1;
    }
    at + SIZES[size].bytes() * (number % SLOTS) as usize
}

/// The names of the two sections for the user with this SID. Each user's
/// camera shows only that user's pictures.
pub fn section_names(user_sid: &str) -> [String; 2] {
    ["Pictures", "Wish"].map(|what| format!("EternalMonitor.Camera{VERSION}.{what}.{user_sid}"))
}

/// The pictures section, seen from either side.
pub struct Pictures(NonNull<u8>);

// SAFETY: every shared field is an atomic, and picture bytes are only copied
// through raw pointers, by the rules at the top.
unsafe impl Send for Pictures {}

impl Pictures {
    /// # Safety
    /// `memory` must stay mapped while this lives, hold [`feed_bytes`] bytes
    /// and start at a page. Only one side may write.
    pub unsafe fn new(memory: NonNull<u8>) -> Self {
        Self(memory)
    }

    fn at(&self, offset: usize) -> *mut u8 {
        // SAFETY: every offset below is inside `feed_bytes`.
        unsafe { self.0.as_ptr().add(offset) }
    }

    fn word(&self, offset: usize) -> &AtomicU32 {
        // SAFETY: inside the section and aligned.
        unsafe { AtomicU32::from_ptr(self.at(offset).cast()) }
    }

    fn long(&self, offset: usize) -> &AtomicU64 {
        // SAFETY: inside the section and aligned.
        unsafe { AtomicU64::from_ptr(self.at(offset).cast()) }
    }

    fn newest_of(&self, size: usize) -> &AtomicU64 {
        self.long(SIZE_HEADERS_AT + SIZE_HEADER * size)
    }

    fn time_of(&self, size: usize, number: u64) -> &AtomicU64 {
        self.long(SIZE_HEADERS_AT + SIZE_HEADER * size + 8 + 8 * (number % SLOTS) as usize)
    }

    /// Host: begins with no picture, for nobody.
    pub fn begin(&self) {
        self.clear();
        self.let_see(None);
        self.word(4).store(VERSION, Ordering::Relaxed);
        self.word(0).store(MAGIC, Ordering::Release);
    }

    /// Host: no picture any more, from this moment on, and none left in the
    /// memory. The next one's number must be higher by at least [`SLOTS`].
    pub fn clear(&self) {
        for (size, bytes) in SIZES.iter().map(|size| size.bytes()).enumerate() {
            if self.newest_of(size).swap(0, Ordering::SeqCst) > 0 {
                // SAFETY: the size's slots, which lie behind each other. A
                // reader sees from the number that its copy is no picture.
                unsafe {
                    self.at(picture_at(size, 0))
                        .write_bytes(0, bytes * SLOTS as usize)
                };
            }
        }
    }

    /// Host: `draw` fills the next picture of this size.
    pub fn write(&self, size: usize, number: u64, now_ms: u64, draw: impl FnOnce(&mut [u8])) {
        assert!(size < SIZES.len() && number > 0);
        // SAFETY: the slot is inside the section, and readers only copy it
        // and look afterwards whether it was written to.
        let slot = unsafe {
            std::slice::from_raw_parts_mut(self.at(picture_at(size, number)), SIZES[size].bytes())
        };
        draw(slot);
        self.time_of(size, number).store(now_ms, Ordering::Relaxed);
        self.newest_of(size).store(number, Ordering::SeqCst);
    }

    /// Host: the one program that may see the pictures.
    pub fn let_see(&self, program: Option<u32>) {
        self.word(SEEN_BY_AT)
            .store(program.unwrap_or(0), Ordering::SeqCst);
    }

    /// DLL: whether the host lets this program see them.
    pub fn may_be_seen_by(&self, program: u32) -> bool {
        program != 0 && self.word(SEEN_BY_AT).load(Ordering::SeqCst) == program
    }

    /// DLL: whether the host speaks this layout.
    pub fn is_known(&self) -> bool {
        self.word(0).load(Ordering::Acquire) == MAGIC
            && self.word(4).load(Ordering::Relaxed) == VERSION
    }

    /// DLL: the number of the picture to show now, if there is a fresh one.
    pub fn newest(&self, size: usize, now_ms: u64) -> Option<u64> {
        let number = self.newest_of(size).load(Ordering::SeqCst);
        let age = now_ms.saturating_sub(self.time_of(size, number).load(Ordering::Relaxed));
        (number > 0 && age <= STALE_AFTER_MS).then_some(number)
    }

    /// DLL: copies the newest picture, unless there is none or the host wrote
    /// over it meanwhile.
    ///
    /// # Safety
    /// `to` must hold the picture's rows (height * 3 / 2) of `pitch` bytes,
    /// and `pitch` must be at least its width.
    pub unsafe fn copy(&self, size: usize, now_ms: u64, to: *mut u8, pitch: usize) -> Option<u64> {
        let number = self.newest(size, now_ms)?;
        let width = SIZES[size].width as usize;
        let from = self.at(picture_at(size, number)).cast_const();
        for row in 0..SIZES[size].height as usize * 3 / 2 {
            // SAFETY: the caller's rows, and the slot's.
            unsafe {
                from.add(row * width)
                    .copy_to_nonoverlapping(to.add(row * pitch), width)
            };
        }
        fence(Ordering::SeqCst);
        let after = self.newest_of(size).load(Ordering::SeqCst);
        (after >= number && after - number < SLOTS - 1).then_some(number)
    }
}

/// What a program takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked {
    /// Which of [`SIZES`].
    pub size: usize,
    /// Its process id.
    pub program: u32,
    /// When it last took a picture, in ms.
    pub at_ms: u64,
}

/// The wish section, seen from either side.
pub struct Wish(NonNull<u8>);

// SAFETY: every field is an atomic.
unsafe impl Send for Wish {}

impl Wish {
    /// # Safety
    /// `memory` must stay mapped while this lives, hold [`WISH_BYTES`] bytes
    /// and start at a page.
    pub unsafe fn new(memory: NonNull<u8>) -> Self {
        Self(memory)
    }

    fn asked_at(&self) -> &AtomicU64 {
        // SAFETY: inside the section and aligned.
        unsafe { AtomicU64::from_ptr(self.0.as_ptr().cast()) }
    }

    fn size(&self) -> &AtomicU32 {
        // SAFETY: inside the section and aligned.
        unsafe { AtomicU32::from_ptr(self.0.as_ptr().add(8).cast()) }
    }

    fn program(&self) -> &AtomicU32 {
        // SAFETY: inside the section and aligned.
        unsafe { AtomicU32::from_ptr(self.0.as_ptr().add(12).cast()) }
    }

    /// DLL: a program takes a picture. Windows gives a camera to one program
    /// at a time.
    pub fn ask(&self, asked: Asked) {
        self.size().store(asked.size as u32, Ordering::Relaxed);
        self.program().store(asked.program, Ordering::Relaxed);
        self.asked_at().store(asked.at_ms, Ordering::Release);
    }

    /// Host: what a program takes now, if one does.
    pub fn asked(&self, now_ms: u64) -> Option<Asked> {
        let at_ms = self.asked_at().load(Ordering::Acquire);
        let recent = at_ms > 0 && now_ms.saturating_sub(at_ms) <= STALE_AFTER_MS;
        let size = self.size().load(Ordering::Relaxed) as usize;
        let program = self.program().load(Ordering::Relaxed);
        (recent && size < SIZES.len()).then_some(Asked {
            size,
            program,
            at_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory as Windows gives it: whole pages, zeroed.
    struct Memory(Vec<u64>);

    impl Memory {
        fn new(bytes: usize) -> Self {
            Self(vec![0; bytes / 8 + 1])
        }

        fn start(&self) -> NonNull<u8> {
            NonNull::new(self.0.as_ptr().cast_mut().cast()).unwrap()
        }
    }

    const NOW: u64 = 50_000;

    fn copy(pictures: &Pictures, size: usize, now: u64) -> Option<(u64, Vec<u8>)> {
        let mut to = vec![0; SIZES[size].bytes()];
        let pitch = SIZES[size].width as usize;
        let number = unsafe { pictures.copy(size, now, to.as_mut_ptr(), pitch) }?;
        Some((number, to))
    }

    #[test]
    fn every_slot_has_its_own_place() {
        let mut slots: Vec<_> = (0..SIZES.len())
            .flat_map(|size| (0..SLOTS).map(move |n| (picture_at(size, n), SIZES[size].bytes())))
            .collect();
        slots.sort();
        assert!(slots[0].0 >= SIZE_HEADERS_AT + SIZE_HEADER * SIZES.len());
        for pair in slots.windows(2) {
            assert_eq!(pair[0].0 + pair[0].1, pair[1].0);
        }
        let last = slots[slots.len() - 1];
        assert_eq!(last.0 + last.1, feed_bytes());
    }

    #[test]
    fn a_picture_arrives_until_it_is_old_or_taken_back() {
        let memory = Memory::new(feed_bytes());
        let pictures = unsafe { Pictures::new(memory.start()) };
        assert!(!pictures.is_known());
        pictures.begin();
        assert!(pictures.is_known());
        assert_eq!(copy(&pictures, 2, NOW), None);

        for number in 1..=5 {
            pictures.write(2, number, NOW, |to| to.fill(number as u8));
        }
        let (number, bytes) = copy(&pictures, 2, NOW + STALE_AFTER_MS).unwrap();
        assert_eq!(number, 5);
        assert!(bytes.iter().all(|b| *b == 5));
        assert_eq!(copy(&pictures, 0, NOW), None, "each size is its own");
        assert_eq!(copy(&pictures, 2, NOW + STALE_AFTER_MS + 1), None);

        pictures.clear();
        assert_eq!(copy(&pictures, 2, NOW), None);
        assert!(
            memory.0[SIZE_HEADERS_AT / 8 + SIZE_HEADER * SIZES.len() / 8..]
                .iter()
                .all(|word| *word == 0)
        );
    }

    #[test]
    fn only_the_program_let_in_may_see() {
        let memory = Memory::new(feed_bytes());
        let pictures = unsafe { Pictures::new(memory.start()) };
        pictures.begin();
        assert!(!pictures.may_be_seen_by(0), "nobody is not a program");
        assert!(!pictures.may_be_seen_by(42));
        pictures.let_see(Some(42));
        assert!(pictures.may_be_seen_by(42));
        assert!(!pictures.may_be_seen_by(43));
        pictures.let_see(None);
        assert!(!pictures.may_be_seen_by(42));
    }

    #[test]
    fn rows_land_at_the_programs_pitch() {
        let memory = Memory::new(feed_bytes());
        let pictures = unsafe { Pictures::new(memory.start()) };
        pictures.begin();
        pictures.write(2, 1, NOW, |to| {
            for (row, bytes) in to.chunks_mut(640).enumerate() {
                bytes.fill(row as u8);
            }
        });
        let mut to = vec![0xEE; 704 * 720];
        unsafe { pictures.copy(2, NOW, to.as_mut_ptr(), 704) }.unwrap();
        for (row, bytes) in to.chunks(704).enumerate() {
            assert!(bytes[..640].iter().all(|b| *b == row as u8));
            assert!(bytes[640..].iter().all(|b| *b == 0xEE));
        }
    }

    /// A reader never gets half of one picture and half of another.
    #[test]
    fn a_picture_is_whole_while_the_host_writes_on() {
        let memory = Memory::new(feed_bytes());
        let writer = unsafe { Pictures::new(memory.start()) };
        let reader = unsafe { Pictures::new(memory.start()) };
        writer.begin();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                for number in 1..=2000 {
                    writer.write(2, number, NOW, |to| to.fill(number as u8));
                }
            });
            let mut seen = 0;
            while seen < 2000 {
                if let Some((number, bytes)) = copy(&reader, 2, NOW) {
                    assert!(number >= seen);
                    assert!(bytes.iter().all(|b| *b == number as u8));
                    seen = number;
                }
            }
        });
    }

    #[test]
    fn a_wish_ends_when_nobody_takes_pictures() {
        let memory = Memory::new(WISH_BYTES);
        let wish = unsafe { Wish::new(memory.start()) };
        assert_eq!(wish.asked(NOW), None);
        let asked = |size| Asked {
            size,
            program: 42,
            at_ms: NOW,
        };
        wish.ask(asked(1));
        assert_eq!(wish.asked(NOW + STALE_AFTER_MS), Some(asked(1)));
        assert_eq!(wish.asked(NOW + STALE_AFTER_MS + 1), None);
        wish.ask(asked(SIZES.len()));
        assert_eq!(wish.asked(NOW), None, "a size there isn't");
    }
}
