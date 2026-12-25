//! Renders the bundled Virtual Display Driver's `vdd_settings.xml` so the
//! managed virtual display can offer the iPad's native resolution.
//!
//! The driver (VirtualDrivers/Virtual-Display-Driver) reads
//! `C:\VirtualDisplayDriver\vdd_settings.xml` at enable time; options absent
//! from the file fall back to driver defaults, so this writes a minimal
//! document: one monitor, a global refresh rate, and a resolution list led by
//! the client's native mode, with every size both ways up. NEEDS_WINDOWS_VERIFY:
//! the driver's acceptance of these exact modes is a hardware-runbook item.
//!
//! The driver reads the resolution list once, when it is turned on (25.5.2
//! and 26.12.3: `loadSettings`, called only as the device is added), and
//! answers Windows from memory after that. The host writes the file only just
//! before it turns the driver on, and replaces it whole.
//!
//! It also names the graphics card the driver renders on: the one driving the
//! main screen. Left unnamed, the driver picks the card with the most video
//! memory. On Intel + NVIDIA laptops that is the NVIDIA card, which drives no
//! screen, and in 0.3.1 diagnostics none of those laptops got the display.

use std::io;
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The Duo's inner screen, landscape.
pub const DUO_INNER: (u32, u32) = (2670, 1878);
/// The Duo's outer screen, portrait-native as the client reports it.
pub const DUO_OUTER: (u32, u32) = (1398, 2034);

/// Whether a reported screen is either of the Duo's, in either orientation.
pub fn is_duo_screen((w, h): (u32, u32)) -> bool {
    [DUO_INNER, DUO_OUTER]
        .iter()
        .any(|&(a, b)| (w, h) == (a, b) || (w, h) == (b, a))
}

/// [`DUO_OUTER`], in either orientation.
pub fn is_duo_outer((w, h): (u32, u32)) -> bool {
    [(w, h), (h, w)].contains(&DUO_OUTER)
}

/// A display mode for the virtual display's mode list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VddMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

impl VddMode {
    /// Taller than wide.
    pub fn upright(&self) -> bool {
        self.height > self.width
    }
}

impl std::fmt::Display for VddMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}@{}", self.width, self.height, self.refresh_hz)
    }
}

/// The modes to advertise for a client with the given native panel, best
/// first: each of [`client_sizes`] at the panel's refresh rate and, for a
/// panel that isn't 60 Hz, at 60 Hz too. The iPad reports portrait-native
/// pixels; the desktop wants landscape, so the long edge becomes the width.
/// Odd dimensions are rounded down — 4:2:0 video encoders need even sizes.
pub fn modes_for_client(screen_px_w: u16, screen_px_h: u16, refresh_hz: u8) -> Vec<VddMode> {
    let refresh = match refresh_hz {
        0 => 60,
        hz => u32::from(hz),
    };
    let mut modes = Vec::new();
    for (width, height) in client_sizes(screen_px_w, screen_px_h) {
        for refresh_hz in [refresh, 60] {
            let mode = VddMode {
                width,
                height,
                refresh_hz,
            };
            if !modes.contains(&mode) {
                modes.push(mode);
            }
        }
    }
    if modes.is_empty() {
        // Safety net the driver definitely supports.
        modes.extend(default_modes());
    }
    modes
}

/// Which way up the second screen stands. The iPad's panel is portrait, but
/// the desktop is landscape unless the user picks Portrait (Settings >
/// Display), for a tall screen such as a chat beside a game.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Orientation {
    #[default]
    Landscape,
    Portrait,
}

/// `modes` (landscape, from [`modes_for_client`] or [`default_modes`]) for
/// a second screen standing `orientation`: in Portrait each size turned on
/// its side, height over width, in the same order. Windows then treats the
/// display as a tall monitor, with no rotation of its own.
pub fn turned(modes: Vec<VddMode>, orientation: Orientation) -> Vec<VddMode> {
    match orientation {
        Orientation::Landscape => modes,
        Orientation::Portrait => modes
            .into_iter()
            .map(|mode| VddMode {
                width: mode.height,
                height: mode.width,
                ..mode
            })
            .collect(),
    }
}

/// `modes` and then the same sizes the other way up: what the driver is
/// given. It reads its list only when it starts, so with both in it turning
/// the second screen is a change of size like any other. The first is still
/// the one it prefers.
pub fn both_ways(modes: Vec<VddMode>) -> Vec<VddMode> {
    // Turned for Portrait, a portrait mode is landscape.
    let other = turned(modes.clone(), Orientation::Portrait);
    [modes, other].concat()
}

/// Smaller sizes at the panel's own shape, as fractions of it. At 100%
/// scale a smaller size makes everything on the second screen larger. Windows
/// picks a default scale from the resolution and the reported screen size,
/// and Microsoft documents a maximum default scale by vertical resolution
/// (https://learn.microsoft.com/windows-hardware/design/component-guidelines/guidance-for-rounded-display-bezels#max-scale-factor).
/// Which scales Windows Settings lists for this display is not checked here.
/// A size smaller than the panel's own at its highest offered scale is what
/// makes the picture larger than the panel's own size can.
const LADDER: [(u32, u32); 4] = [(3, 4), (2, 3), (1, 2), (2, 5)];

/// The smallest size at the panel's shape, landscape (see [`turned`]).
const LADDER_FLOOR: (u32, u32) = (800, 600);

/// Common sizes in other shapes (16:9, 16:10, 4:3), largest first. The
/// largest of each shape that fits inside the panel is offered; the iPad
/// shows it with bars. 1920x1080 is the driver's safety net.
const STANDARD: [&[(u32, u32)]; 3] = [
    &[(2560, 1440), (1920, 1080), (1600, 900), (1280, 720)],
    &[
        (2560, 1600),
        (1920, 1200),
        (1680, 1050),
        (1440, 900),
        (1280, 800),
    ],
    &[(2048, 1536), (1600, 1200), (1400, 1050), (1024, 768)],
];

/// The smallest size in another shape.
const STANDARD_FLOOR: (u32, u32) = (1024, 720);

/// At most this many sizes; sizes in other shapes give way first.
const MOST_SIZES: usize = 10;

/// The sizes the second screen offers for a client's panel, in the order
/// the app lists them: the panel's own size first, the default; then
/// [`LADDER`] at the same shape down to [`LADDER_FLOOR`], and the shape
/// fitted to that floor unless the rung above is within about 10% of it,
/// each within a pixel of the shape (the exact shape often has no smaller
/// size with even sides); then [`STANDARD`] sizes no larger than the panel.
/// Even sides, no duplicates, at most [`MOST_SIZES`].
pub fn client_sizes(screen_px_w: u16, screen_px_h: u16) -> Vec<(u32, u32)> {
    let long = u32::from(screen_px_w.max(screen_px_h)) & !1;
    let short = u32::from(screen_px_w.min(screen_px_h)) & !1;
    if long < 640 || short < 480 {
        return Vec::new();
    }
    let mut sizes = vec![(long, short)];
    let push = |sizes: &mut Vec<(u32, u32)>, size: (u32, u32), floor: (u32, u32)| {
        let fits = size.0 >= floor.0 && size.1 >= floor.1 && size.0 <= long && size.1 <= short;
        if fits && sizes.len() < MOST_SIZES && !sizes.contains(&size) {
            sizes.push(size);
        }
    };
    let (wide, tall) = (u64::from(long), u64::from(short));
    for (num, den) in LADDER {
        let low = (wide * u64::from(num) / u64::from(den)) & !1;
        push(&mut sizes, shaped([low, low + 2], wide, tall), LADDER_FLOOR);
    }
    // The shape fitted to the floor: 600 lines, or 800 wide when narrower
    // than 4:3, with the height kept at the floor or above.
    let (floor_w, floor_h) = (u64::from(LADDER_FLOOR.0), u64::from(LADDER_FLOOR.1));
    let width = (floor_h * wide).div_ceil(tall).max(floor_w) & !1;
    let fitted = (0..3)
        .map(|step| shaped([width + 2 * step], wide, tall))
        .find(|&(_, height)| u64::from(height) >= floor_h);
    let above = sizes.last().copied();
    if let (Some(fitted), Some(above)) = (fitted, above) {
        if fitted.0 * 10 <= above.0 * 9 {
            push(&mut sizes, fitted, LADDER_FLOOR);
        }
    }
    for shape in STANDARD {
        if let Some(&size) = shape.iter().find(|&&(w, h)| w <= long && h <= short) {
            push(&mut sizes, size, STANDARD_FLOOR);
        }
    }
    push(&mut sizes, (1920, 1080), STANDARD_FLOOR);
    sizes
}

/// Of the even `widths`, the one whose nearest even height keeps the
/// `wide` by `tall` shape best, with that height.
fn shaped<const N: usize>(widths: [u64; N], wide: u64, tall: u64) -> (u32, u32) {
    widths
        .map(|width| (width, nearest_even(width * tall, wide)))
        .into_iter()
        .min_by_key(|&(width, height)| (u64::from(height) * wide).abs_diff(width * tall))
        .map(|(width, height)| (width as u32, height))
        .expect("at least one width")
}

/// The even number nearest `num / den`.
fn nearest_even(num: u64, den: u64) -> u32 {
    ((num + den) / (2 * den) * 2) as u32
}

/// The modes to offer when the iPad's screen size is not known yet.
pub fn default_modes() -> Vec<VddMode> {
    vec![VddMode {
        width: 1920,
        height: 1080,
        refresh_hz: 60,
    }]
}

/// The sizes in `modes`, in order, once each.
pub fn sizes(modes: &[VddMode]) -> Vec<(u32, u32)> {
    let mut sizes = Vec::new();
    for mode in modes {
        if !sizes.contains(&(mode.width, mode.height)) {
            sizes.push((mode.width, mode.height));
        }
    }
    sizes
}

/// The three text sizes among the `offered` second screen sizes: the
/// iPad's own, with the most room, then Normal and Bigger text, about three
/// quarters and half as wide in the same shape. None when it offers fewer.
pub fn text_sizes(offered: &[(u32, u32)]) -> Option<[(u32, u32); 3]> {
    let own = *offered.first()?;
    let shape = |(w, h): (u32, u32)| f64::from(w) / f64::from(h);
    let nearest = |part: f64| {
        let off = |size: (u32, u32)| (f64::from(size.0) / f64::from(own.0) - part).abs();
        offered
            .iter()
            .copied()
            .filter(|size| (shape(*size) / shape(own) - 1.0).abs() < 0.01)
            .min_by(|a, b| off(*a).total_cmp(&off(*b)))
    };
    let sizes = [own, nearest(0.75)?, nearest(0.5)?];
    (sizes[0] != sizes[1] && sizes[1] != sizes[2] && sizes[0] != sizes[2]).then_some(sizes)
}

/// The mode to ask the second screen for among a client's `modes`: the
/// size chosen for that iPad while the list still offers it, either way up,
/// at the panel's refresh rate; otherwise the panel's own mode.
pub fn requested_mode(modes: &[VddMode], chosen: Option<(u32, u32)>) -> Option<VddMode> {
    chosen
        .and_then(|(width, height)| {
            let find = |size| modes.iter().find(|m| (m.width, m.height) == size);
            find((width, height)).or_else(|| find((height, width)))
        })
        .or(modes.first())
        .copied()
}

/// The modes to try in turn when `requested` is to be set on a display
/// given `modes` ([`both_ways`]): it, then the panel's own standing the same
/// way when the driver doesn't take it.
pub fn modes_to_try(requested: VddMode, modes: &[VddMode]) -> Vec<VddMode> {
    let mut tries = vec![requested];
    if let Some(&native) = modes
        .iter()
        .find(|mode| mode.upright() == requested.upright())
    {
        if (native.width, native.height) != (requested.width, requested.height) {
            tries.push(native);
        }
    }
    tries
}

/// The largest side of a second screen mode: the most H.264 encoders take
/// (level 6.2 is 8192 wide).
pub const LARGEST_SIDE: u32 = 8192;

/// Whether a size read from the saved file can be a second screen mode:
/// landscape or portrait ([`Orientation`]), even sides for 4:2:0 encoders,
/// no smaller than [`LADDER_FLOOR`] either way up and no side over
/// [`LARGEST_SIDE`]. No refresh rate is saved with it; the iPad's own is
/// used.
fn usable_size((width, height): (u32, u32)) -> bool {
    let (long, short) = (width.max(height), width.min(height));
    width % 2 == 0
        && height % 2 == 0
        && long >= LADDER_FLOOR.0
        && short >= LADDER_FLOOR.1
        && long <= LARGEST_SIDE
}

/// In the app data folder: the second screen's size chosen for each iPad.
pub const RESOLUTION_RECORD: &str = "vdd-resolutions.json";

/// The three choices of the second screen's text size, in the order of
/// [`text_sizes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    MoreRoom,
    Normal,
    Bigger,
}

impl TextSize {
    pub const ALL: [Self; 3] = [Self::MoreRoom, Self::Normal, Self::Bigger];
}

/// What was chosen with a saved [`Size`], where a PC can draw the text sizes
/// at the iPad's own pixels (`crate::sharp_text`). An entry without one is
/// from an earlier version, or from a PC that can't.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// A text size. The size saved with it is the one earlier versions set
    /// for it.
    Text(TextSize),
    /// Those pixels, whatever size they make the text.
    Exact,
    /// The iPad's own pixels, at this scale chosen in Windows' display
    /// settings, in percent.
    Scale(u32),
}

/// What an iPad's second screen gets ([`ResolutionMemory::pick`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Text(TextSize),
    /// Bigger text, chosen for the Duo's outer screen in an earlier version.
    /// It was twice as large as the screen's own pixels there, more than
    /// Bigger text is now, and stays so.
    DuoBigger,
    /// Windows' scale stays as it is.
    Exact((u32, u32)),
    Scale(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    width: u32,
    height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    how: Option<How>,
}

/// An entry as earlier builds of this change may have saved it: one marked
/// `windows` was a size kept from Windows' display settings, outside the
/// sizes offered, and is not a choice.
#[derive(Deserialize)]
struct SavedSize {
    width: u32,
    height: u32,
    #[serde(default)]
    windows: bool,
    #[serde(default)]
    how: Option<How>,
}

/// The second screen's size chosen in the app for each iPad, by the id it
/// sends when it connects, where that isn't the size it starts at. Always
/// one of the sizes offered for that iPad when it was chosen; one its list
/// no longer offers falls back to the iPad's own ([`requested_mode`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResolutionChoices(std::collections::BTreeMap<u64, Size>);

impl ResolutionChoices {
    /// None chosen when the file is missing or unreadable. An entry with a
    /// size that can't be a mode ([`usable_size`]), or one kept from
    /// Windows' display settings by an earlier build, is dropped; the rest
    /// are kept.
    pub fn load(path: &Path) -> Self {
        let saved: std::collections::BTreeMap<u64, SavedSize> = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self(
            saved
                .into_iter()
                .filter(|(_, size)| !size.windows && usable_size((size.width, size.height)))
                .map(|(device, size)| {
                    let (width, height, how) = (size.width, size.height, size.how);
                    (device, Size { width, height, how })
                })
                .collect(),
        )
    }

    pub fn chosen(&self, device: u64) -> Option<(u32, u32)> {
        self.0.get(&device).map(|size| (size.width, size.height))
    }
}

/// [`ResolutionChoices`], the file they are kept in, if any, and the
/// writer that saves them there.
#[derive(Debug, Default)]
pub struct ResolutionMemory {
    pub choices: ResolutionChoices,
    /// An iPad with no choice starts at Normal text ([`text_sizes`]), not at
    /// its own size (`settings::SettingsFile::new_ipads_normal_text`).
    pub normal_text: bool,
    /// A Duo with no choice starts at Bigger text: at Normal the menu bar and
    /// the pointer of a Mac are hard to see on a screen that small.
    pub duo_bigger_text: bool,
    pub path: Option<std::path::PathBuf>,
    pub saver: std::sync::Arc<RecordSaver>,
}

impl ResolutionMemory {
    pub fn open(path: std::path::PathBuf) -> Self {
        Self {
            choices: ResolutionChoices::load(&path),
            path: Some(path),
            ..Default::default()
        }
    }

    /// The size for the iPad `device` among its `modes`: the one chosen, or
    /// the one it starts at. None for its own.
    pub fn size_for(&self, device: u64, modes: &[VddMode]) -> Option<(u32, u32)> {
        let chosen = self.choices.chosen(device);
        chosen.or_else(|| self.starts_at(device, modes))
    }

    /// An iPad that sent no id can't have a choice kept, so it always gets
    /// its own size.
    fn starts_at(&self, device: u64, modes: &[VddMode]) -> Option<(u32, u32)> {
        if !self.normal_text || device == 0 {
            return None;
        }
        text_sizes(&sizes(modes)).map(|sizes| sizes[self.first_text(sizes[0]) as usize])
    }

    /// The text size an iPad with this panel starts at on a new install.
    fn first_text(&self, own: (u32, u32)) -> TextSize {
        if self.duo_bigger_text && is_duo_screen(own) {
            TextSize::Bigger
        } else {
            TextSize::Normal
        }
    }

    /// What the iPad `device` gets among its `modes`, on a PC that can draw
    /// the text sizes at the iPad's own pixels. An earlier version's entry
    /// at the size it set for Normal or Bigger is that text size. One at the
    /// iPad's own pixels stays as it is, whatever scale Windows has there.
    pub fn pick(&self, device: u64, modes: &[VddMode]) -> Option<Pick> {
        let texts = text_sizes(&sizes(modes));
        let Some(saved) = self.choices.0.get(&device) else {
            self.starts_at(device, modes)?;
            return Some(Pick::Text(self.first_text(texts?[0])));
        };
        let size = (saved.width, saved.height);
        let earlier = |sizes: [(u32, u32); 3]| {
            let is = |at: usize| sizes[at] == size || sizes[at] == (size.1, size.0);
            [TextSize::Normal, TextSize::Bigger]
                .into_iter()
                .find(|text| is(*text as usize))
        };
        let text = match saved.how {
            Some(How::Scale(percent)) => return Some(Pick::Scale(percent)),
            Some(How::Text(text)) => texts.and(Some(text)),
            Some(How::Exact) => None,
            None => texts.and_then(earlier),
        };
        if saved.how.is_none() && text == Some(TextSize::Bigger) && is_duo_outer(texts?[0]) {
            return Some(Pick::DuoBigger);
        }
        Some(text.map_or(Pick::Exact(size), Pick::Text))
    }

    fn put(&mut self, device: u64, (width, height): (u32, u32), how: How) -> bool {
        let how = Some(how);
        let size = Size { width, height, how };
        self.choices.0.insert(device, size) != Some(size)
    }

    /// A text size chosen for the iPad `device`. Whether anything changed.
    pub fn choose_text(&mut self, device: u64, modes: &[VddMode], text: TextSize) -> bool {
        let Some(sizes) = text_sizes(&sizes(modes)).filter(|_| device != 0) else {
            return false;
        };
        if self.normal_text && self.first_text(sizes[0]) == text {
            return self.choices.0.remove(&device).is_some();
        }
        if text == TextSize::Bigger && self.pick(device, modes) == Some(Pick::DuoBigger) {
            return false;
        }
        self.put(device, sizes[text as usize], How::Text(text))
    }

    /// Those pixels chosen for the iPad `device`, not a text size, on a PC
    /// that can draw these at the iPad's own. Whether anything changed.
    pub fn choose_exact(&mut self, device: u64, modes: &[VddMode], size: (u32, u32)) -> bool {
        let offered = sizes(modes);
        if device == 0 || !offered.contains(&size) {
            return false;
        }
        if !self.normal_text && offered.first() == Some(&size) {
            return self.choices.0.remove(&device).is_some();
        }
        self.put(device, size, How::Exact)
    }

    /// The scale the second screen of the iPad `device` was given in
    /// Windows' display settings, at the iPad's own pixels. `three`: the
    /// text sizes' scales there. Whether anything changed.
    pub fn keep_scale(
        &mut self,
        device: u64,
        modes: &[VddMode],
        percent: u32,
        three: Option<[u32; 3]>,
    ) -> bool {
        let is = three.and_then(|three| three.iter().position(|scale| *scale == percent));
        if let Some(at) = is {
            return self.choose_text(device, modes, TextSize::ALL[at]);
        }
        match sizes(modes).first() {
            Some(&own) if device != 0 => self.put(device, own, How::Scale(percent)),
            _ => false,
        }
    }

    /// What is saved for the iPad `device`, to put it back later.
    pub fn saved(&self, device: u64) -> Option<Size> {
        self.choices.0.get(&device).copied()
    }

    pub fn put_back(&mut self, device: u64, saved: Option<Size>) {
        match saved {
            Some(saved) => self.choices.0.insert(device, saved),
            None => self.choices.0.remove(&device),
        };
    }

    /// Chosen in the app for the iPad `device` among its `modes`. The size
    /// it starts at forgets the choice; a size not listed, the size already
    /// chosen, or an iPad that sent no id changes nothing. Whether anything
    /// changed.
    pub fn choose(&mut self, device: u64, modes: &[VddMode], size: (u32, u32)) -> bool {
        let offered = sizes(modes);
        let choices = &mut self.choices;
        if device == 0 || !offered.contains(&size) || choices.chosen(device) == Some(size) {
            return false;
        }
        if self.starts_at(device, modes).or(offered.first().copied()) == Some(size) {
            return self.choices.0.remove(&device).is_some();
        }
        let (width, height) = size;
        let how = None;
        self.choices.0.insert(device, Size { width, height, how });
        true
    }

    /// Chosen for the device `device` in macOS' display settings, which can
    /// list sizes of its own. Whether anything changed.
    #[cfg(target_os = "macos")]
    pub fn keep(&mut self, device: u64, modes: &[VddMode], size: (u32, u32)) -> bool {
        if device == 0 || !usable_size(size) || self.size_for(device, modes) == Some(size) {
            return false;
        }
        let (width, height) = size;
        let how = None;
        self.choices.0.insert(device, Size { width, height, how });
        true
    }

    /// Hand the choices to the writer: no disk access here, so the window's
    /// thread, which calls this holding the memory's lock, never waits for
    /// the disk.
    pub fn save(&self) {
        if let (Some(path), Ok(text)) = (&self.path, serde_json::to_string(&self.choices)) {
            self.saver.queue(path.clone(), text);
        }
    }
}

/// Writes a small record on a thread of its own, as the second screen
/// record is written (#137): resolutions, sides, the driver's last start. The
/// newest content is kept until it is on disk: a write that fails is tried
/// again after [`RECORD_RETRY`], and at quit. Newer content replaces older
/// content not written yet.
pub struct RecordSaver {
    state: parking_lot::Mutex<RecordSaving>,
    /// Wakes the writer: content to write.
    work: parking_lot::Condvar,
    /// Wakes [`RecordSaver::flush`]: content was written.
    idle: parking_lot::Condvar,
    write: fn(&Path, &str) -> io::Result<()>,
}

/// The pause before a failed write of a record is tried again.
pub const RECORD_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Default)]
struct RecordSaving {
    /// The newest content, until it is on disk, and its number.
    next: Option<(std::path::PathBuf, String)>,
    version: u64,
    busy: bool,
    running: bool,
    /// The last write failed: the writer waits [`RECORD_RETRY`].
    failed: bool,
    /// A quit waits for the content: failed writes are tried again at once.
    flushing: bool,
}

impl std::fmt::Debug for RecordSaver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordSaver").finish_non_exhaustive()
    }
}

impl Default for RecordSaver {
    fn default() -> Self {
        Self::with_writer(write_record)
    }
}

pub(crate) fn write_record(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    replace(path, text)
}

impl RecordSaver {
    pub(crate) fn with_writer(write: fn(&Path, &str) -> io::Result<()>) -> Self {
        Self {
            state: Default::default(),
            work: Default::default(),
            idle: Default::default(),
            write,
        }
    }

    /// Write `text` to `path` on the writer's thread, in place of content
    /// still waiting. Returns at once.
    pub fn queue(self: &std::sync::Arc<Self>, path: std::path::PathBuf, text: String) {
        let start = {
            let mut state = self.state.lock();
            state.next = Some((path, text));
            state.version += 1;
            !std::mem::replace(&mut state.running, true)
        };
        self.work.notify_one();
        if start {
            let saver = std::sync::Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("record-save".into())
                .spawn(move || saver.run());
            if let Err(error) = spawned {
                self.state.lock().running = false;
                tracing::warn!(%error, "Could not start saving a second screen setting");
            }
        }
    }

    fn run(&self) {
        let mut state = self.state.lock();
        loop {
            let Some((path, text)) = state.next.clone() else {
                self.work.wait(&mut state);
                continue;
            };
            let version = state.version;
            state.busy = true;
            let written =
                parking_lot::MutexGuard::unlocked(&mut state, || (self.write)(&path, &text));
            state.busy = false;
            match written {
                // Newer content waits its own turn.
                Ok(()) if state.version == version => {
                    state.next = None;
                    state.failed = false;
                }
                Ok(()) => state.failed = false,
                Err(error) => {
                    if !state.failed {
                        tracing::warn!(
                            %error,
                            "Could not save a second screen setting — trying again"
                        );
                    }
                    state.failed = true;
                }
            }
            self.idle.notify_all();
            if state.failed {
                // A pause, cut short by newer content or a quit; short while a
                // quit waits.
                let pause = if state.flushing {
                    std::time::Duration::from_millis(100)
                } else {
                    RECORD_RETRY
                };
                let _ = self
                    .work
                    .wait_until(&mut state, std::time::Instant::now() + pause);
            }
        }
    }

    /// Whether the newest content is not on disk yet.
    pub fn pending(&self) -> bool {
        let state = self.state.lock();
        state.busy || state.next.is_some()
    }

    /// Quitting: try the newest content again now if a write failed, and
    /// wait up to `timeout` for it to be on disk. If the writer never
    /// started, it is written here. Whether the newest content is on disk.
    pub fn flush(&self, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut state = self.state.lock();
        if !state.running {
            let Some((path, text)) = state.next.clone() else {
                return true;
            };
            drop(state);
            let written = (self.write)(&path, &text).is_ok();
            if written {
                self.state.lock().next = None;
            }
            return written;
        }
        // Wakes a writer pausing after a failure.
        state.flushing = true;
        self.work.notify_all();
        while state.busy || state.next.is_some() {
            if self.idle.wait_until(&mut state, deadline).timed_out() {
                return !state.busy && state.next.is_none();
            }
        }
        true
    }
}

/// `sizes` for a log line: `1920x1080 1600x1200`.
pub fn sizes_text(sizes: &[(u32, u32)]) -> String {
    sizes
        .iter()
        .map(|(width, height)| format!("{width}x{height}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The mode to set on the virtual display after it attached, when Windows
/// picked another one. The driver offers the iPad's mode first, but Windows
/// restores the mode it last saved for these displays: 800x600 when the
/// driver's own settings were in place the first time, which is how the
/// vendor installer leaves them.
///
/// It remembers the refresh rate with it: 60 Hz for a 120 Hz iPad, if one of
/// that size ran at 60 Hz before. A screen at the right size but slower than
/// asked (`hz`, `None` when Windows doesn't say) is set too, except to the
/// mode `refused` for its rate before. A faster one stays: the stream takes
/// every second picture of it, and a change would only make it blink.
pub fn mode_to_set(
    requested: Option<VddMode>,
    attached: (u32, u32),
    hz: Option<u32>,
    refused: Option<VddMode>,
) -> Option<VddMode> {
    requested.filter(|mode| {
        (mode.width, mode.height) != attached || (slower(hz, *mode) && refused != Some(*mode))
    })
}

/// Whether a screen running at `hz` shows fewer pictures than `mode` asks
/// for. Windows gives 119.88 Hz as 119 and 59.94 Hz as 59, and 0 or 1 for a
/// rate it doesn't name.
pub fn slower(hz: Option<u32>, mode: VddMode) -> bool {
    hz.is_some_and(|hz| hz > 1 && hz + 1 < mode.refresh_hz)
}

/// When the requested mode cannot be set (the driver offers only its own
/// list), the largest offered size that fits inside it, so the screen is
/// as sharp as it can be instead of staying at 800x600.
pub fn best_offered(requested: VddMode, offered: &[(u32, u32)]) -> Option<(u32, u32)> {
    offered
        .iter()
        .copied()
        .filter(|&(w, h)| w <= requested.width && h <= requested.height)
        .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
}

/// Render the settings document. Pure so tests can assert the exact bytes.
/// `gpu` is the DXGI adapter description the driver matches its render
/// adapter by; without it the driver chooses.
pub fn render(modes: &[VddMode], gpu: Option<&str>) -> String {
    render_with(modes, gpu, false)
}

/// The driver's own log at its default level, for Windows 10 only, so the
/// host can read why Windows added no monitor (`crate::vdd_driver_log`).
/// The driver reads `<logging>` anywhere in the file when it starts. Only
/// the host's whole-file write has it: the next whole write without it, as
/// on Windows 11, drops it.
const DRIVER_LOG: &str = "    <options>\n        <logging>true</logging>\n    </options>\n";

/// [`render`], with the driver's own log on when `driver_log` is set.
/// Without it, the bytes are exactly [`render`]'s, as 0.3.6 wrote them.
pub fn render_with(modes: &[VddMode], gpu: Option<&str>, driver_log: bool) -> String {
    let global_refresh = modes.first().map_or(60, |m| m.refresh_hz);
    let mut xml = String::with_capacity(512);
    xml.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    xml.push_str("<vdd_settings>\n");
    xml.push_str("    <monitors>\n        <count>1</count>\n    </monitors>\n");
    if let Some(gpu) = gpu {
        xml.push_str(&gpu_element(gpu));
    }
    xml.push_str("    <global>\n");
    xml.push_str(&format!(
        "        <g_refresh_rate>{global_refresh}</g_refresh_rate>\n"
    ));
    xml.push_str("    </global>\n");
    xml.push_str("    <resolutions>\n");
    for mode in modes {
        xml.push_str(&format!(
            "        <resolution>\n            <width>{}</width>\n            \
             <height>{}</height>\n            <refresh_rate>{}</refresh_rate>\n        \
             </resolution>\n",
            mode.width, mode.height, mode.refresh_hz
        ));
    }
    xml.push_str("    </resolutions>\n");
    xml.push_str(SWAP_CHAIN);
    xml.push_str(CURSOR);
    if driver_log {
        xml.push_str(DRIVER_LOG);
    }
    xml.push_str("</vdd_settings>\n");
    xml
}

/// Keeps the driver on Direct3D 11, which every driver before 26.12.3 used.
/// 26.12.3 takes Windows' frames with Direct3D 12 where Windows 11 offers it
/// (IddCx 1.11) unless told not to. It throws each frame away, and this host
/// reads the screen from Windows, so that gains nothing here. Older drivers
/// ignore the block.
const SWAP_CHAIN: &str =
    "    <iddcx>\n        <D3D12SwapChain>false</D3D12SwapChain>\n    </iddcx>\n";

/// The driver's hardware cursor, as its own sample file sets it. Without
/// `<cursor>` the driver leaves it off, and Windows draws the pointer into
/// the virtual display's image, so Desktop Duplication has no pointer to
/// report apart from it and an iPad can't draw it. With it on, the second
/// screen reports the pointer like any other screen. The driver reads a
/// missing size as -1, so the whole block is written.
const CURSOR: &str = "    <cursor>\n        <HardwareCursor>true</HardwareCursor>\n        \
                      <CursorMaxY>128</CursorMaxY>\n        <CursorMaxX>128</CursorMaxX>\n        \
                      <AlphaCursorSupport>true</AlphaCursorSupport>\n        \
                      <XorCursorSupportLevel>2</XorCursorSupportLevel>\n    </cursor>\n";

/// The hardware cursor a driver gives Windows when it starts, as its
/// settings set it. Windows draws a pointer image larger than this into
/// the picture itself (measured on the reference PC with a 160 px pointer
/// and a 128 px cap).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorCaps {
    pub max_x: u32,
    pub max_y: u32,
    /// `AlphaCursorSupport`, and the XOR level as the driver reads it.
    pub alpha: bool,
    pub xor: i32,
}

impl CursorCaps {
    /// Whether a pointer image of this size goes to the hardware cursor.
    pub fn takes(&self, (width, height): (u32, u32)) -> bool {
        width <= self.max_x && height <= self.max_y
    }
}

/// What the running driver does with the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DriverCursor {
    /// It gives Windows a hardware cursor with these caps, which takes
    /// every pointer type up to their size.
    Hardware(CursorCaps),
    /// It has none: Windows draws the pointer into the picture.
    Software,
    /// This host can't tell. Then the pointer is handled as in 0.3.4
    /// (`capture::PointerPlace::Unknown`).
    Unknown,
}

/// The cursor a settings document gives the driver, read as the driver
/// reads it (`EnabledQuery` and `GetIntegerSetting` in its `Driver.cpp`):
/// for each setting, the first element of that name whose first child is
/// text decides. Only the text `true` turns a switch on, and numbers are
/// read as `std::stoi` reads them, a missing or unreadable one as -1. A
/// document that is not well-formed is `Unknown`.
///
/// Only a cursor that takes every pointer type counts as `Hardware`: with
/// alpha off, or XOR support off (the driver reads the level but, up to
/// 26.12.3, always gives full support), Windows' choice for the types it
/// doesn't take isn't documented, and so is a size the driver can't use.
pub fn cursor_set_by(xml: &str) -> DriverCursor {
    use quick_xml::events::Event;
    const NAMES: [&[u8]; 5] = [
        b"HardwareCursor",
        b"AlphaCursorSupport",
        b"CursorMaxX",
        b"CursorMaxY",
        b"XorCursorSupportLevel",
    ];
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut values: [Option<String>; 5] = Default::default();
    // The setting whose first child is next, and whether a setting's
    // element is open.
    let (mut current, mut inside) = (None, false);
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag)) => {
                current = NAMES
                    .iter()
                    .position(|name| tag.local_name().as_ref() == *name);
                inside |= current.is_some();
            }
            Ok(Event::End(_)) => (current, inside) = (None, false),
            // XmlLite expands `&#116;` and `&amp;` into the text; quick-xml
            // reports them apart. Where that could change a setting, the
            // answer is not known.
            Ok(Event::GeneralRef(_)) if inside => return DriverCursor::Unknown,
            // XmlLite reads white space alone as another kind of node.
            Ok(Event::Text(text)) if text.iter().all(u8::is_ascii_whitespace) => current = None,
            Ok(Event::Text(text)) => {
                if let Some(slot) = current.take().filter(|&slot| values[slot].is_none()) {
                    values[slot] = Some(String::from_utf8_lossy(text.as_ref()).into_owned());
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return DriverCursor::Unknown,
            Ok(_) => current = None,
        }
    }
    let switch = |slot: usize| values[slot].as_deref() == Some("true");
    let number = |slot: usize| values[slot].as_deref().map_or(-1, stoi);
    if !switch(0) {
        return DriverCursor::Software;
    }
    let xor = match number(4) {
        level @ 0..=3 => level,
        // The driver's default for a level it doesn't know: full support.
        _ => 2,
    };
    match (u32::try_from(number(2)), u32::try_from(number(3))) {
        (Ok(max_x @ 1..), Ok(max_y @ 1..)) if switch(1) && matches!(xor, 2 | 3) => {
            DriverCursor::Hardware(CursorCaps {
                max_x,
                max_y,
                alpha: true,
                xor,
            })
        }
        _ => DriverCursor::Unknown,
    }
}

/// `std::stoi` as the driver uses it: leading white space, a sign and
/// digits, ignoring what follows them; -1 (the driver's "unset") when
/// there are no digits or the number doesn't fit.
fn stoi(text: &str) -> i32 {
    let text = text.trim_start();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1, &text[1..]),
        Some(b'+') => (1, &text[1..]),
        _ => (1, text),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end]
        .parse::<i64>()
        .ok()
        .and_then(|value| i32::try_from(sign * value).ok())
        .unwrap_or(-1)
}

/// One start of the driver: the boot, and the device's last arrival
/// (`DEVPKEY_Device_LastArrivalDate`, a FILETIME). On the reference PC each
/// Enable changed the arrival and a driver turned off kept it; an arrival
/// only counts with the boot it came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverInstance {
    pub boot_id: u32,
    pub arrival: u64,
}

/// The driver as Configuration Manager reads it: one start running, none
/// running, or a read that failed or was ambiguous.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverRun {
    Running(DriverInstance),
    Off,
    Unreadable,
}

/// What a driver start read, kept on disk so a relaunched host knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorRecord {
    pub instance: DriverInstance,
    /// SHA-256 of the settings file it started with, for the logs.
    pub settings_sha256: String,
    pub cursor: DriverCursor,
}

/// What the driver starts with when this host's Enable starts it: the
/// file's cursor (`cursor_set_by`), if the driver reads `<cursor>`
/// (`reads_cursor`) and the registry leaves the file in charge
/// (`overridden` when it doesn't, see `file_in_charge`). The version that
/// says whether it reads `<cursor>` is the installer's, which may not be
/// the running driver's, so an older one is not taken to mean no cursor.
pub fn starting_cursor(xml: Option<&str>, reads_cursor: bool, overridden: bool) -> DriverCursor {
    match xml {
        Some(xml) if reads_cursor && !overridden => cursor_set_by(xml),
        _ => DriverCursor::Unknown,
    }
}

/// The record to keep after an Enable that succeeded: a driver running
/// after it (`after`) that was seen off before it (`before`) started in
/// this Enable, with the file this host just wrote (`xml`, read as
/// `starting_cursor`). An Enable that found it running (AlreadyDone, or a
/// relaunch with the driver left on), or couldn't tell, keeps no record:
/// the one on disk decides (`running_cursor`).
pub fn record_after_enable(
    before: DriverRun,
    after: DriverRun,
    xml: Option<&str>,
    cursor: DriverCursor,
) -> Option<CursorRecord> {
    let (DriverRun::Off, DriverRun::Running(instance)) = (before, after) else {
        return None;
    };
    Some(CursorRecord {
        instance,
        settings_sha256: xml.map_or_else(String::new, |xml| {
            let digest = ring::digest::digest(&ring::digest::SHA256, xml.as_bytes());
            digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
        }),
        cursor,
    })
}

/// What the running driver does with the pointer: what the record says,
/// when it is of this very start of the driver (same boot, same arrival);
/// `Unknown` for any other, and when the driver is not running.
pub fn running_cursor(record: Option<&CursorRecord>, running: DriverRun) -> DriverCursor {
    match (record, running) {
        (Some(record), DriverRun::Running(running)) if record.instance == running => record.cursor,
        _ => DriverCursor::Unknown,
    }
}

/// Where the record is kept, beside the app's other files.
pub const CURSOR_RECORD: &str = "vdd-cursor.json";

pub fn load_record(path: &Path) -> Option<CursorRecord> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The record of the driver's last start: at once for this host, and in its
/// file, if any, for a relaunched one.
#[derive(Debug, Default)]
pub struct CursorMemory {
    latest: Option<CursorRecord>,
    path: Option<std::path::PathBuf>,
    pub saver: std::sync::Arc<RecordSaver>,
}

impl CursorMemory {
    pub fn open(path: std::path::PathBuf) -> Self {
        Self {
            path: Some(path),
            ..Default::default()
        }
    }

    /// The driver started. The record goes to the writer: the second screen,
    /// which is coming up, never waits for the disk. A crash before it is
    /// written leaves the record of an earlier start, which says nothing
    /// about this one ([`running_cursor`]).
    pub fn note(&mut self, record: CursorRecord) {
        if let (Some(path), Ok(text)) = (&self.path, serde_json::to_string(&record)) {
            self.saver.queue(path.clone(), text);
        }
        self.latest = Some(record);
    }

    /// The last start this host noted, or the one in the file.
    pub fn record(&self) -> Option<CursorRecord> {
        let kept = || load_record(self.path.as_deref()?);
        self.latest.clone().or_else(kept)
    }
}

/// Whether the installed driver reads `<cursor>` at all: releases from
/// 24.10.27 on do. `version` is as [`driver_version`] gives it, such as
/// `25.05.03`; not one that doesn't read as a version.
pub fn driver_reads_cursor(version: &str) -> bool {
    let parts: Option<Vec<u32>> = version
        .trim()
        .split('.')
        .map(|part| part.parse().ok())
        .collect();
    match parts.as_deref() {
        Some([year, month, day, ..]) => (*year, *month, *day) >= (24, 10, 27),
        _ => false,
    }
}

/// A value under the driver's registry key, as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegValue {
    /// The key or the value doesn't exist.
    Absent,
    /// It exists; the text, for a string read as one.
    Present(String),
    /// Any other error.
    Failed,
}

/// The settings folder the driver uses without `VDDPATH`, and the one this
/// host writes to.
pub(crate) const DRIVER_FOLDER: &str = r"C:\VirtualDisplayDriver";

/// The driver's folder, where it reads its settings and writes its log: its
/// `VDDPATH` when set, else `C:\VirtualDisplayDriver`. None when `VDDPATH`
/// couldn't be read, or is empty.
pub fn driver_folder(vddpath: &RegValue) -> Option<std::path::PathBuf> {
    match vddpath {
        RegValue::Absent => Some(DRIVER_FOLDER.into()),
        RegValue::Present(path) if !path.trim().is_empty() => Some(path.trim().into()),
        _ => None,
    }
}

/// [`driver_folder`] for this PC now.
#[cfg(windows)]
pub fn driver_folder_now() -> Option<std::path::PathBuf> {
    driver_folder(&registry_value("VDDPATH", true))
}

/// The cursor values the driver reads from its registry key before the
/// file (`EnabledQuery`, `GetIntegerSetting`).
pub const REGISTRY_CURSOR_VALUES: [&str; 5] = [
    "HARDWARECURSOR",
    "ALPHACURSORSUPPORT",
    "CURSORMAXX",
    "CURSORMAXY",
    "XORCURSORSUPPORTLEVEL",
];

/// Whether the driver reads its cursor from the file this host writes: its
/// `VDDPATH` (read at `DriverEntry`) is unset or names
/// `C:\VirtualDisplayDriver`, ignoring case and a trailing `\`, as
/// `vdd_snapshot::collect` compares it, and no cursor value is set under
/// its key. A value that couldn't be read may be either.
pub fn file_in_charge(vddpath: &RegValue, cursor_values: &[RegValue]) -> bool {
    let folder = match vddpath {
        RegValue::Absent => true,
        RegValue::Present(path) => path
            .trim_end_matches('\\')
            .eq_ignore_ascii_case(DRIVER_FOLDER),
        RegValue::Failed => false,
    };
    folder && cursor_values.iter().all(|value| *value == RegValue::Absent)
}

/// Whether the driver's registry key may take the cursor away from the
/// file this host writes (`file_in_charge`, read now).
#[cfg(windows)]
pub fn registry_overrides_cursor() -> bool {
    let vddpath = registry_value("VDDPATH", true);
    let cursor: Vec<RegValue> = REGISTRY_CURSOR_VALUES
        .iter()
        .map(|name| registry_value(name, false))
        .collect();
    !file_in_charge(&vddpath, &cursor)
}

/// One value under HKLM\SOFTWARE\MikeTheTech\VirtualDisplayDriver, with its
/// text when `text` (a REG_SZ; any other type fails).
#[cfg(windows)]
fn registry_value(name: &str, text: bool) -> RegValue {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_ANY, RRF_RT_REG_SZ,
    };
    let key = w!(r"SOFTWARE\MikeTheTech\VirtualDisplayDriver");
    let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut buffer = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    let result = unsafe {
        if text {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key,
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        } else {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key,
                PCWSTR(name.as_ptr()),
                RRF_RT_ANY,
                None,
                None,
                None,
            )
        }
    };
    match result {
        ERROR_SUCCESS => {
            let end = buffer
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(buffer.len());
            RegValue::Present(String::from_utf16_lossy(&buffer[..end]))
        }
        ERROR_FILE_NOT_FOUND => RegValue::Absent,
        _ => RegValue::Failed,
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn gpu_element(gpu: &str) -> String {
    format!(
        "    <gpu>\n        <friendlyname>{}</friendlyname>\n    </gpu>\n",
        escape(gpu)
    )
}

/// The graphics card to name for the driver: the one driving the main
/// screen. `adapters` are in DXGI order, as the driver enumerates them. The
/// driver matches by description and takes the first match, so a name
/// several adapters share is pinned only when the first of them is the one
/// with screens and the others have none: Windows lists some laptops'
/// integrated card twice. Otherwise the error says why for the log.
pub fn gpu_to_pin<'a>(
    main_screen: Option<&'a str>,
    adapters: &[crate::vdd_snapshot::Adapter],
) -> Result<&'a str, &'static str> {
    let name = main_screen
        .filter(|name| !name.is_empty())
        .ok_or("no adapter drives the main screen")?;
    let mut named = adapters
        .iter()
        .filter(|adapter| same_card(&adapter.description, name));
    if let Some(first) = named.next() {
        let mut rest = named.peekable();
        if rest.peek().is_some() && (first.outputs == 0 || rest.any(|a| a.outputs > 0)) {
            return Err("two graphics cards have the same name");
        }
    }
    Ok(name)
}

/// Where a parsed settings document names its render adapter, and how to
/// make it name another one.
enum GpuSlot {
    /// The text of the one `<friendlyname>`, as a byte range.
    Name(Range<usize>),
    /// A self-closing `<friendlyname/>` or `<gpu/>`, to be written out.
    Empty(Range<usize>, &'static str),
    /// Right after the start tag of `<gpu>` without a name, or of the root.
    Insert(usize, &'static str),
}

/// A character XML 1.0 allows in a document.
fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}'))
}

/// An XML name, loosely: what the driver's parser and Expat accept.
fn xml_name(name: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(name) else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == ':')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.'))
}

/// Elements carry no attributes: neither this host nor the driver's own
/// file writes any, so a file with one is not a file this host edits.
fn check_tag(tag: &quick_xml::events::BytesStart) -> Result<(), &'static str> {
    if !xml_name(tag.name().as_ref()) {
        return Err("an element name is not valid XML");
    }
    if !tag.attributes_raw().iter().all(u8::is_ascii_whitespace) {
        return Err("an element has attributes, which this file never has");
    }
    Ok(())
}

/// The declaration this host writes or the driver ships:
/// `<?xml version="1.0"( encoding="utf-8|UTF-8")?( standalone="yes|no")??>`,
/// with either quote.
fn xml_declaration(raw: &str) -> bool {
    let attribute =
        |name: &str, value: &str| [format!(" {name}=\"{value}\""), format!(" {name}='{value}'")];
    let optional = |name: &str, values: &[&str]| {
        std::iter::once(String::new())
            .chain(values.iter().flat_map(|value| attribute(name, value)))
            .collect::<Vec<_>>()
    };
    let encodings = optional("encoding", &["utf-8", "UTF-8"]);
    let standalones = optional("standalone", &["yes", "no"]);
    attribute("version", "1.0").iter().any(|version| {
        encodings.iter().any(|encoding| {
            standalones
                .iter()
                .any(|standalone| raw == format!("<?xml{version}{encoding}{standalone}?>"))
        })
    })
}

/// Find the render adapter's place by parsing `xml`. Only the shapes this
/// host writes and the driver ships are edited: the declaration above at
/// the start, comments, whitespace, elements without attributes, and text
/// with only predefined entities and legal character references. Anything
/// else is refused, including a DOCTYPE, processing instructions, CDATA and
/// characters XML does not allow; so is anything the driver could read
/// differently from this host: a name outside `<gpu>`, a second name or
/// `<gpu>`, markup inside the name, or text or elements outside the
/// `<vdd_settings>` root. The driver matches `friendlyname` by local name
/// anywhere.
fn gpu_slot(xml: &str) -> Result<GpuSlot, &'static str> {
    use quick_xml::events::Event;
    if !xml.chars().all(xml_char) {
        return Err("the file has characters XML does not allow");
    }
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut open: Vec<Vec<u8>> = Vec::new();
    let (mut root, mut closed, mut slot) = (None, false, None);
    let (mut gpus, mut names, mut name_start) = (0, 0, 0);
    loop {
        let before = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .map_err(|_| "the file is not well-formed XML")?;
        let after = reader.buffer_position() as usize;
        let in_name = open.last().is_some_and(|name| name == b"friendlyname");
        let outside = open.is_empty();
        match event {
            Event::Start(_) | Event::Empty(_) if closed => {
                return Err("there is markup after the root element")
            }
            Event::Start(_) | Event::Empty(_) if in_name => {
                return Err("the graphics card name contains markup")
            }
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                check_tag(tag)?;
                let empty = matches!(event, Event::Empty(_));
                let name = tag.local_name().as_ref().to_vec();
                match (open.len(), name.as_slice()) {
                    (0, b"vdd_settings") if !empty => root = Some(after),
                    (0, _) => return Err("the root element is not <vdd_settings>"),
                    (1, b"gpu") => {
                        gpus += 1;
                        slot = Some(if empty {
                            GpuSlot::Empty(before..after, "gpu")
                        } else {
                            GpuSlot::Insert(after, "gpu")
                        });
                    }
                    (2, b"friendlyname") if open[1] == b"gpu" => {
                        names += 1;
                        name_start = after;
                        if empty {
                            slot = Some(GpuSlot::Empty(before..after, "friendlyname"));
                        }
                    }
                    (_, b"friendlyname") => return Err("a graphics card name is outside <gpu>"),
                    (_, b"gpu") => return Err("a <gpu> element is not directly in the root"),
                    _ => {}
                }
                if !empty {
                    open.push(name);
                }
            }
            Event::End(_) => {
                if in_name {
                    slot = Some(GpuSlot::Name(name_start..before));
                }
                open.pop();
                closed = open.is_empty();
            }
            Event::Text(text) if outside && !text.iter().all(u8::is_ascii_whitespace) => {
                return Err("there is text outside the root element")
            }
            Event::GeneralRef(_) if outside => {
                return Err("there is text outside the root element")
            }
            // Only the very first thing in the file may be the declaration.
            Event::Decl(_) if before != 0 || !xml_declaration(&xml[before..after]) => {
                return Err("the XML declaration is not one this file has")
            }
            Event::Decl(_) => {}
            Event::GeneralRef(ref reference) => {
                let known = if reference.is_char_ref() {
                    matches!(reference.resolve_char_ref(), Ok(Some(c)) if xml_char(c))
                } else {
                    let name: &[u8] = reference.as_ref();
                    matches!(name, b"lt" | b"gt" | b"amp" | b"apos" | b"quot")
                };
                if !known {
                    return Err("the file uses an entity XML does not define");
                }
            }
            Event::Text(ref text) if text.windows(3).any(|w| w == b"]]>") => {
                return Err("the file is not well-formed XML")
            }
            Event::Comment(ref text)
                if text.windows(2).any(|w| w == b"--") || text.ends_with(b"-") =>
            {
                return Err("a comment is not well-formed XML")
            }
            Event::Text(_) | Event::Comment(_) => {}
            Event::Eof => break,
            // A DOCTYPE, processing instructions, CDATA, or anything newer.
            _ => return Err("the file uses XML this host does not edit"),
        }
    }
    let root = root
        .filter(|_| closed)
        .ok_or("there is no complete <vdd_settings> element")?;
    if gpus > 1 || names > 1 {
        return Err("it names more than one graphics card");
    }
    Ok(slot.unwrap_or(GpuSlot::Insert(root, "vdd_settings")))
}

/// `xml` naming `gpu` as the render adapter, everything else byte for byte
/// as it was. The edit is checked by parsing the result. `Err` says why the
/// document was left alone.
fn gpu_edit(xml: &str, gpu: &str) -> Result<String, &'static str> {
    let (bom, body) = match xml.strip_prefix('\u{feff}') {
        Some(body) => ("\u{feff}", body),
        None => ("", xml),
    };
    let nl = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let name = escape(gpu);
    let element = format!("<friendlyname>{name}</friendlyname>");
    let (range, text) = match gpu_slot(body)? {
        GpuSlot::Name(range) => (range, name.clone()),
        GpuSlot::Empty(range, "gpu") => (range, format!("<gpu>{element}</gpu>")),
        GpuSlot::Empty(range, _) => (range, element),
        GpuSlot::Insert(at, "gpu") => (at..at, format!("{nl}        {element}")),
        GpuSlot::Insert(at, _) => (
            at..at,
            format!("{nl}    <gpu>{nl}        {element}{nl}    </gpu>"),
        ),
    };
    let edited = format!("{}{text}{}", &body[..range.start], &body[range.end..]);
    match gpu_slot(&edited) {
        Ok(GpuSlot::Name(range)) if edited[range.clone()] == name => Ok(format!("{bom}{edited}")),
        _ => Err("the edited file did not parse as intended"),
    }
}

/// `xml` naming `gpu` as the render adapter, everything else as it was;
/// `None` when the document is not one this can edit safely.
pub fn with_gpu(xml: &str, gpu: &str) -> Option<String> {
    gpu_edit(xml, gpu).ok()
}

/// Point the settings file the host does not otherwise write at `gpu`.
/// True when it changed: a file read from a code page is written back as
/// UTF-8 even when it already names `gpu`. A missing file stays missing:
/// without one the driver offers its built-in modes, and a document holding
/// only a GPU would leave it none. A file that does not parse as expected
/// is left alone, and the error says why.
pub fn pin_gpu_in(path: &Path, gpu: &str) -> io::Result<bool> {
    let (current, legacy) = read_settings(path)?;
    let updated = gpu_edit(&current, gpu)
        .map_err(|reason| io::Error::new(io::ErrorKind::InvalidData, reason))?;
    if updated == current && !legacy {
        return Ok(false);
    }
    write_settings(path, legacy, || replace(path, &updated))?;
    Ok(true)
}

/// Whether two graphics card names are one card to the driver, which
/// compares them ignoring case.
pub fn same_card(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// A name that leaves the card to the driver: none, empty or `default`.
fn driver_chooses(name: &str) -> bool {
    let name = name.trim();
    name.is_empty() || name.eq_ignore_ascii_case("default")
}

/// The graphics card the document names, `None` when it leaves the card to
/// the driver. `Err` when the document is not one this host edits.
pub fn named_gpu(xml: &str) -> Result<Option<String>, &'static str> {
    let body = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    match gpu_slot(body)? {
        GpuSlot::Name(range) => {
            let text = quick_xml::escape::unescape(&body[range])
                .map_err(|_| "the graphics card name is not valid XML text")?;
            Ok((!driver_chooses(&text)).then(|| text.trim().to_string()))
        }
        _ => Ok(None),
    }
}

/// What to do to the settings file's graphics card name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinChange {
    /// Name this card.
    Write(String),
    /// Take back this host's earlier name: the driver chooses again.
    Reset,
    /// Nothing to change.
    Leave,
    /// Another app or the user named a card; it stays, and the driver
    /// renders there.
    Refuse(&'static str),
}

/// Why a card someone else named stays.
pub const NAMED_ELSEWHERE: &str = "the settings file names a card this host did not";

/// Whose name the file may hold: this host replaces a name only when it
/// installed the driver (`owned`), when the file leaves the card to the
/// driver, or when the name is one it recorded writing (`ours`). Other apps
/// share this driver and its file. With no card to name (`wanted` is
/// `None`), this host's own earlier name is taken back, so the file never
/// keeps a pin the log says was not made.
pub fn pin_change(
    named: Option<&str>,
    wanted: Option<&str>,
    owned: bool,
    ours: &[&str],
) -> PinChange {
    let is_ours = |name: &str| ours.iter().any(|ours| same_card(ours, name));
    match (wanted, named) {
        (Some(card), Some(name)) if same_card(card, name) => PinChange::Leave,
        (Some(_), Some(name)) if !owned && !is_ours(name) => PinChange::Refuse(NAMED_ELSEWHERE),
        (Some(card), _) => PinChange::Write(card.to_string()),
        (None, Some(name)) if is_ours(name) => PinChange::Reset,
        (None, _) => PinChange::Leave,
    }
}

/// What `apply_pin` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinOutcome {
    Named,
    Unchanged,
    Reset,
    Kept(&'static str),
}

/// Whether Setup installed the virtual display driver beside the app in
/// `app_dir`, and it is still that install, by the rule of `Test-Owned` in
/// installer/scripts/vdd-device.ps1. Up to 0.3.8 Setup ran the driver's own
/// setup and recorded its uninstaller and version in this marker. Now it
/// installs the driver package itself, which registers nothing, and records
/// [`OWN_INSTALL`]. Another app that replaced or upgraded the driver since
/// changed or added a registration, and the marker no longer counts.
pub fn driver_owned(app_dir: &Path) -> bool {
    let marker = app_dir
        .join("driver")
        .join("installed-by-eternalmonitor.txt");
    let Ok(marker) = std::fs::read_to_string(marker) else {
        return false;
    };
    match driver_registration() {
        Some((location, version)) => marker_matches(&marker, &location, &version),
        None => marker == OWN_INSTALL,
    }
}

/// What Setup noted about the driver beside the app in `app_dir`, in one log
/// line: which step it is in, and whether it gave up on the package it ships
/// (`Read-Record` in installer/scripts/vdd-device.ps1).
#[cfg(windows)]
pub(crate) fn log_setup_record(app_dir: &Path) {
    let Ok(text) = std::fs::read_to_string(app_dir.join("driver").join("setup-record.json")) else {
        return;
    };
    tracing::info!(
        driver = %driver_version().unwrap_or_else(|| "none".to_string()),
        "Setup's record of the display driver: {}",
        setup_record(&text)
    );
}

/// Nothing from the file goes into the log as it is.
#[cfg(any(windows, test))]
fn setup_record(text: &str) -> String {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase", default)]
    #[derive(Default)]
    struct Record {
        step: String,
        refused: String,
        boot: u64,
    }
    let Ok(record) = serde_json::from_str::<Record>(text.trim_start_matches('\u{feff}')) else {
        return "unreadable".to_string();
    };
    let step = match record.step.as_str() {
        "" => "done",
        "install" => "install",
        "update" => "update",
        _ => "other",
    };
    format!(
        "step={step} refused={} waits_for_restart={}",
        !record.refused.is_empty(),
        record.boot != 0
    )
}

/// The marker's text when Setup installed the driver package itself.
const OWN_INSTALL: &str = "EternalMonitor";

/// Whether the marker records the driver registered at `location` with
/// `version`: its uninstaller's path and the version on two lines, compared
/// ignoring case as PowerShell's `-eq` does in the scripts.
fn marker_matches(marker: &str, location: &str, version: &str) -> bool {
    let location = location.strip_suffix('\\').unwrap_or(location);
    let expected = format!("{location}\\unins000.exe\r\n{version}");
    marker.to_lowercase() == expected.to_lowercase()
}

/// The virtual display driver's version ([`release_of`]).
pub fn driver_version() -> Option<String> {
    #[cfg(windows)]
    let package = crate::vdd_device::package_version();
    #[cfg(not(windows))]
    let package = None;
    release_of(package, driver_registration().map(|(_, version)| version))
}

/// The driver's release: the version of the `package` its device uses, when
/// that names one, such as 26.12.3.103. The package the 25.05.03 setup
/// installs says 23.40.36.27, so there it is the version that `setup`
/// registered. EternalMonitor's Setup updates the package and leaves that
/// registration as it was.
fn release_of(package: Option<String>, setup: Option<String>) -> Option<String> {
    package
        .filter(|version| driver_reads_cursor(version))
        .or(setup)
}

/// Where the driver's own setup registered it, and its version, as the
/// scripts read it: the first uninstall entry with both.
#[cfg(windows)]
fn driver_registration() -> Option<(String, String)> {
    [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1",
    ]
    .into_iter()
    .find_map(|key| {
        let value = |name| crate::diagnostics::registry_value(key, name);
        Some((value("InstallLocation")?, value("DisplayVersion")?))
    })
}

#[cfg(not(windows))]
fn driver_registration() -> Option<(String, String)> {
    None
}

/// Remember the cards this host may have written into the settings file
/// last, one per line, or that it wrote none. The record is replaced as the
/// settings file is, so a crash or power cut leaves the old or the new one.
pub fn remember_pins(record: &Path, names: &[&str]) -> io::Result<()> {
    if names.is_empty() {
        return match std::fs::remove_file(record) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    if let Some(parent) = record.parent() {
        std::fs::create_dir_all(parent)?;
    }
    replace(record, &names.join("\n"))
}

/// Make the settings file at `path` name `wanted`, changing only the card,
/// under the rules of `pin_change`. `record` holds the names this host
/// recorded writing. A missing file stays missing, and one that does not
/// parse as expected is left alone; the error says why. A file read from a
/// code page is written back as UTF-8 even when its card stays, so the
/// driver reads all of it.
pub fn apply_pin(
    path: &Path,
    record: &Path,
    owned: bool,
    wanted: Option<&str>,
) -> io::Result<PinOutcome> {
    let invalid = |reason| io::Error::new(io::ErrorKind::InvalidData, reason);
    let (current, legacy) = read_settings(path)?;
    let named = named_gpu(&current).map_err(invalid)?;
    let ours = recorded_pins(record);
    let ours: Vec<&str> = ours.iter().map(String::as_str).collect();
    let unchanged = |outcome| {
        if legacy {
            write_settings(path, legacy, || replace(path, &current))?;
        }
        Ok(outcome)
    };
    let (name, outcome) = match pin_change(named.as_deref(), wanted, owned, &ours) {
        PinChange::Leave => return unchanged(PinOutcome::Unchanged),
        PinChange::Refuse(reason) => return unchanged(PinOutcome::Kept(reason)),
        PinChange::Write(card) => (card, PinOutcome::Named),
        PinChange::Reset => ("default".to_string(), PinOutcome::Reset),
    };
    let updated = gpu_edit(&current, &name).map_err(invalid)?;
    let new_record = (outcome == PinOutcome::Named).then_some(name.as_str());
    record_around(record, new_record, &ours, || {
        write_settings(path, legacy, || replace(path, &updated))
    })?;
    Ok(outcome)
}

/// `write` the settings file, `new` taking the place of `ours` as the names
/// this host wrote, with the record true wherever a crash or power cut
/// stops it: until the file is replaced it may hold either, so the record
/// holds both; once it is, only `new`. With `new` as `None` the record
/// keeps `ours` until the file no longer names them. When the write fails,
/// the record goes back to `ours`.
fn record_around(
    record: &Path,
    new: Option<&str>,
    ours: &[&str],
    write: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut both = ours.to_vec();
    both.extend(new.filter(|new| !ours.iter().any(|name| same_card(name, new))));
    let grew = both.len() > ours.len();
    if grew {
        remember_pins(record, &both)?;
    }
    write().inspect_err(|_| {
        if grew {
            let _ = remember_pins(record, ours);
        }
    })?;
    // A record left holding both is still true.
    let _ = remember_pins(record, new.as_slice());
    Ok(())
}

/// The names this host recorded writing: one, or more after a write that
/// a crash or power cut stopped.
fn recorded_pins(record: &Path) -> Vec<String> {
    let Ok(ours) = std::fs::read_to_string(record) else {
        return Vec::new();
    };
    ours.lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(String::from)
        .collect()
}

/// Write the whole settings file at `path` with `modes`, naming `wanted`
/// under the rules of `pin_change`: a card someone else named stays named
/// in the new file. A missing file names no card. A file this host cannot
/// read may name anyone's card, so it is replaced only where any name may
/// be, on a driver Setup installed and with a card to name; otherwise it is
/// left as it is and the error says why. `record` holds the names this
/// host recorded writing.
pub fn write_with_pin(
    path: &Path,
    record: &Path,
    owned: bool,
    modes: &[VddMode],
    wanted: Option<&str>,
) -> io::Result<PinOutcome> {
    write_with_pin_logged(path, record, owned, modes, wanted, false)
}

/// [`write_with_pin`], with the driver's own log on when `driver_log` is
/// set ([`render_with`]): on Windows 10 only.
pub fn write_with_pin_logged(
    path: &Path,
    record: &Path,
    owned: bool,
    modes: &[VddMode],
    wanted: Option<&str>,
    driver_log: bool,
) -> io::Result<PinOutcome> {
    let (named, legacy) = match read_settings(path) {
        Ok((current, legacy)) => match named_gpu(&current) {
            Ok(named) => (named, legacy),
            Err(_) if owned && wanted.is_some() => (None, legacy),
            Err(reason) => return Err(io::Error::new(io::ErrorKind::InvalidData, reason)),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => (None, false),
        Err(error) => return Err(error),
    };
    let ours = recorded_pins(record);
    let ours: Vec<&str> = ours.iter().map(String::as_str).collect();
    let (name, outcome) = match pin_change(named.as_deref(), wanted, owned, &ours) {
        PinChange::Leave => (named, PinOutcome::Unchanged),
        PinChange::Refuse(reason) => (named, PinOutcome::Kept(reason)),
        PinChange::Write(card) => (Some(card), PinOutcome::Named),
        PinChange::Reset => (None, PinOutcome::Reset),
    };
    let write = || {
        write_settings(path, legacy, || {
            write_to_with(path, modes, name.as_deref(), driver_log)
        })
    };
    match outcome {
        PinOutcome::Named => record_around(record, name.as_deref(), &ours, write)?,
        PinOutcome::Reset => record_around(record, None, &ours, write)?,
        _ => write()?,
    }
    Ok(outcome)
}

/// What the snapshot reports as asked of the driver after `apply_pin`: the
/// card the file names for this host, or why it names none.
pub fn pin_result(
    wanted: Result<&str, &'static str>,
    applied: &io::Result<PinOutcome>,
) -> Result<String, &'static str> {
    match (wanted, applied) {
        (Err(reason), _) => Err(reason),
        (Ok(_), Ok(PinOutcome::Kept(reason))) => Err(reason),
        (Ok(_), Err(_)) => Err("the settings file was left as it is"),
        (Ok(card), Ok(_)) => Ok(card.to_string()),
    }
}

/// The settings file as text, and whether it was in a legacy code page.
/// Another tool may have saved it as UTF-16 (Windows PowerShell's
/// `Out-File` does), with a byte order mark or, as XML allows, without one;
/// or in a Windows code page, as Notepad's ANSI does, keeping the driver's
/// `encoding='utf-8'` declaration or naming the code page. It is read and,
/// when this host writes it, written back as UTF-8, the encoding the
/// driver's own file has and every file this host writes. The driver's XML
/// reader takes UTF-8 and UTF-16 but not double-byte code pages: declared,
/// it reads nothing; otherwise it stops at the first byte it cannot read,
/// keeping only the settings before it. A UTF-16 or code page
/// document's declaration names UTF-8 with it, so the declaration always
/// names what is on disk. UTF-8 keeps any byte order mark. Any other
/// encoding, UTF-32 included, is left alone, and the error says so.
fn read_settings(path: &Path) -> io::Result<(String, bool)> {
    decode_settings(&std::fs::read(path)?, ANSI).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the settings file is in no encoding this host reads",
        )
    })
}

/// `CP_ACP`: the system's ANSI code page, which Notepad and other older
/// tools save text in.
const ANSI: u32 = 0;

/// `bytes` as text, and whether they were in a code page; text that is not
/// UTF and declares no other encoding is in code page `ansi`.
fn decode_settings(bytes: &[u8], ansi: u32) -> Option<(String, bool)> {
    let (text, legacy) = decode_text(bytes, ansi)?;
    // XML never holds NUL: text with one was read in the wrong encoding,
    // such as UTF-32 without a byte order mark, which reads as UTF-8.
    (!text.contains('\0')).then_some((text, legacy))
}

fn decode_text(bytes: &[u8], ansi: u32) -> Option<(String, bool)> {
    // UTF-32's byte order marks; the little-endian one starts like UTF-16's.
    if bytes.starts_with(&[0xFF, 0xFE, 0, 0]) || bytes.starts_with(&[0, 0, 0xFE, 0xFF]) {
        return None;
    }
    let (units, big_endian): (&[u8], bool) = match bytes {
        [0xFF, 0xFE, rest @ ..] => (rest, false),
        [0xFE, 0xFF, rest @ ..] => (rest, true),
        // "<?" without a byte order mark (XML 1.0, appendix F).
        [b'<', 0, b'?', 0, ..] => (bytes, false),
        [0, b'<', 0, b'?', ..] => (bytes, true),
        _ => return decode_bytes(bytes, ansi),
    };
    let (pairs, odd) = units.as_chunks::<2>();
    if !odd.is_empty() {
        return None;
    }
    let units = pairs.iter().map(|&pair| {
        if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        }
    });
    let text = char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .ok()?;
    let label = encoding_label(text.as_bytes()).map(|label| text[label].to_ascii_lowercase());
    match label.as_deref() {
        Some("utf-16" | "utf-16le" | "utf-16be") => Some((declared_utf8(text), false)),
        _ => Some((text, false)),
    }
}

/// Bytes in an 8-bit encoding: UTF-8, or the code page the declaration
/// names. Without one, bytes that are not UTF-8 are in code page `ansi`;
/// so are bytes declared UTF-8 that are not, as Notepad leaves the driver's
/// file when it saves it as ANSI. A UTF-8 file with stray bytes is neither:
/// one with a byte order mark, or, in a single-byte code page, one that
/// still holds UTF-8 beyond ASCII, which that code page's text all but
/// never does. Read in the code page, its UTF-8 text would be garbled.
fn decode_bytes(bytes: &[u8], ansi: u32) -> Option<(String, bool)> {
    let label = encoding_label(bytes).map(|label| bytes[label].to_ascii_lowercase());
    let code_page = match label.as_deref() {
        None | Some(b"utf-8") => match String::from_utf8(bytes.to_vec()) {
            Ok(text) => return Some((text, false)),
            Err(_) if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) => return None,
            Err(_) if single_byte(ansi) && holds_utf8(bytes) => return None,
            Err(_) => ansi,
        },
        Some(label) => match std::str::from_utf8(label).ok().and_then(code_page) {
            Some(code_page) => code_page,
            // The declaration is not one this host edits.
            None => {
                return String::from_utf8(bytes.to_vec())
                    .ok()
                    .map(|text| (text, false))
            }
        },
    };
    let text = decode_code_page(bytes, code_page)?;
    Some((declared_utf8(text), true))
}

/// The Windows multi-byte code page an XML encoding name stands for. The
/// driver's reader takes none of these, declared or not; it does take the
/// single-byte ones, so a file declaring one stays as it is.
fn code_page(label: &str) -> Option<u32> {
    let numbered = ["windows-", "x-windows-", "cp", "x-cp"]
        .iter()
        .find_map(|prefix| label.strip_prefix(prefix)?.parse().ok());
    let code_page = numbered.or(match label {
        "shift_jis" | "shift-jis" | "sjis" | "ms_kanji" | "windows-31j" => Some(932),
        "gb2312" | "gbk" | "x-gbk" => Some(936),
        "euc-kr" | "ks_c_5601-1987" | "ks_c_5601-1989" | "ksc5601" | "uhc" => Some(949),
        "big5" => Some(950),
        "gb18030" => Some(54936),
        _ => None,
    })?;
    [932, 936, 949, 950, 54936]
        .contains(&code_page)
        .then_some(code_page)
}

/// `bytes` in Windows code page `code_page`; `None` when any byte is not
/// a character there, or off Windows.
#[cfg(windows)]
fn decode_code_page(bytes: &[u8], code_page: u32) -> Option<String> {
    use windows::Win32::Globalization::{MultiByteToWideChar, MB_ERR_INVALID_CHARS};
    if bytes.is_empty() {
        return Some(String::new());
    }
    let length = unsafe { MultiByteToWideChar(code_page, MB_ERR_INVALID_CHARS, bytes, None) };
    let mut wide = vec![0u16; usize::try_from(length).ok().filter(|&n| n > 0)?];
    let length =
        unsafe { MultiByteToWideChar(code_page, MB_ERR_INVALID_CHARS, bytes, Some(&mut wide)) };
    String::from_utf16(wide.get(..usize::try_from(length).ok().filter(|&n| n > 0)?)?).ok()
}

#[cfg(not(windows))]
fn decode_code_page(_bytes: &[u8], _code_page: u32) -> Option<String> {
    None
}

/// Whether Windows code page `code_page` has one byte per character.
#[cfg(windows)]
fn single_byte(code_page: u32) -> bool {
    use windows::Win32::Globalization::{GetCPInfo, CPINFO};
    let mut info = CPINFO::default();
    unsafe { GetCPInfo(code_page, &mut info) }.is_ok() && info.MaxCharSize == 1
}

#[cfg(not(windows))]
fn single_byte(_code_page: u32) -> bool {
    false
}

/// Whether `bytes` hold a UTF-8 character beyond ASCII anywhere.
fn holds_utf8(bytes: &[u8]) -> bool {
    bytes.utf8_chunks().any(|chunk| !chunk.valid().is_ascii())
}

/// Where the XML declaration at the start of `xml` names its encoding.
fn encoding_label(xml: &[u8]) -> Option<std::ops::Range<usize>> {
    let end = xml
        .starts_with(b"<?xml")
        .then(|| xml.windows(2).position(|w| w == b"?>"))??;
    let declaration = &xml[..end];
    let at = declaration.windows(9).position(|w| w == b"encoding=")? + 9;
    let quote = *declaration.get(at).filter(|&&c| c == b'"' || c == b'\'')?;
    let length = declaration[at + 1..].iter().position(|&c| c == quote)?;
    Some(at + 1..at + 1 + length)
}

/// `xml` with its declaration's encoding named as UTF-8, quote and all else
/// unchanged.
fn declared_utf8(xml: String) -> String {
    match encoding_label(xml.as_bytes()) {
        Some(label) => format!("{}utf-8{}", &xml[..label.start], &xml[label.end..]),
        None => xml,
    }
}

/// Keep the file at `path` as it is, beside it, as
/// `vdd_settings.xml.bak-<YYYYMMDD>`, or `-2`, `-3`… when today's backups
/// hold something else; one that holds the same bytes is kept as it is.
/// The backup's file name.
fn back_up(path: &Path) -> io::Result<String> {
    back_up_dated(path, &utc_date(std::time::SystemTime::now()))
}

/// `back_up` on `date`.
fn back_up_dated(path: &Path, date: &str) -> io::Result<String> {
    use std::io::Write;
    let original = std::fs::read(path)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut n = 1;
    loop {
        let backup = match n {
            1 => format!("{name}.bak-{date}"),
            n => format!("{name}.bak-{date}-{n}"),
        };
        let at = path.with_file_name(&backup);
        match std::fs::read(&at) {
            Ok(held) if held == original => return Ok(backup),
            Ok(_) => n += 1,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut file = std::fs::File::create_new(&at)?;
                file.write_all(&original)?;
                file.sync_all()?;
                return Ok(backup);
            }
            Err(error) => return Err(error),
        }
    }
}

/// `time`'s UTC date as `YYYYMMDD` (Howard Hinnant's civil_from_days).
fn utc_date(time: std::time::SystemTime) -> String {
    let seconds = time
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let days = (seconds / 86_400) as i64 + 719_468;
    let era = days / 146_097;
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}")
}

/// Replace the settings file with `write`. One read from a code page
/// (`legacy`) is backed up first, and its conversion logged once done.
fn write_settings(
    path: &Path,
    legacy: bool,
    write: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let backup = legacy.then(|| back_up(path)).transpose()?;
    write()?;
    if let Some(backup) = backup {
        tracing::info!(
            backup,
            "Wrote vdd_settings.xml as UTF-8; the original is kept beside it"
        );
    }
    Ok(())
}

/// Write atomically (tmp + rename) so the driver never reads a torn file.
/// Creates the directory if the driver hasn't made it yet.
pub fn write_to(path: &Path, modes: &[VddMode], gpu: Option<&str>) -> io::Result<()> {
    write_to_with(path, modes, gpu, false)
}

/// [`write_to`], with the driver's own log on when `driver_log` is set.
fn write_to_with(
    path: &Path,
    modes: &[VddMode],
    gpu: Option<&str>,
    driver_log: bool,
) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "settings path has no parent")
    })?;
    std::fs::create_dir_all(parent)?;
    replace(path, &render_with(modes, gpu, driver_log))
}

/// The new contents reach the disk before they replace the file, so an
/// interrupted write leaves the old file whole.
fn replace(path: &Path, contents: &str) -> io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setups_record_is_logged_without_what_names_the_pc() {
        for (text, says) in [
            (
                "\u{feff}{\"Step\":\"\",\"Refused\":\"2CB2\",\"Boot\":0}",
                "step=done refused=true waits_for_restart=false",
            ),
            (
                r#"{"Step":"update","Boot":5,"Device":"ROOT"}"#,
                "step=update refused=false waits_for_restart=true",
            ),
            (
                r#"{"Step":"C:\\Users"}"#,
                "step=other refused=false waits_for_restart=false",
            ),
            ("{", "unreadable"),
        ] {
            assert_eq!(setup_record(text), says);
        }
    }

    #[test]
    fn ipad_portrait_panel_becomes_landscape_lead_mode() {
        // iPad Pro 11" M4: 1668x2420 portrait native, 120 Hz.
        let modes = modes_for_client(1668, 2420, 120);
        assert_eq!(
            modes[0],
            VddMode {
                width: 2420,
                height: 1668,
                refresh_hz: 120
            }
        );
        assert_eq!(
            modes[1],
            VddMode {
                width: 2420,
                height: 1668,
                refresh_hz: 60
            },
            "a 60 Hz variant backs up high-refresh panels"
        );
        assert!(
            modes.contains(&VddMode {
                width: 1920,
                height: 1080,
                refresh_hz: 60
            }),
            "the safety mode stays in the list"
        );
    }

    /// Native first; smaller sizes at the panel's shape down to 800x600, and
    /// the shape fitted to 600 lines; then the largest 16:9, 16:10 and 4:3
    /// sizes inside the panel, and 1920x1080.
    #[test]
    fn the_mode_list_offers_smaller_sizes_at_the_ipads_shape() {
        type Sizes = &'static [(u32, u32)];
        // The panel, how many sizes have its shape, and the list.
        let cases: [((u16, u16), usize, Sizes); 5] = [
            // An 8.3-inch iPad, reported in portrait: 2/5 would be 594 lines.
            (
                (1488, 2266),
                5,
                &[
                    (2266, 1488),
                    (1700, 1116),
                    (1510, 992),
                    (1132, 744),
                    (914, 600),
                    (1920, 1080),
                    (1920, 1200),
                    (1600, 1200),
                ],
            ),
            // 11-inch iPad Pro, reported in landscape.
            (
                (2388, 1668),
                6,
                &[
                    (2388, 1668),
                    (1790, 1250),
                    (1592, 1112),
                    (1194, 834),
                    (956, 668),
                    (858, 600),
                    (1920, 1080),
                    (1920, 1200),
                    (2048, 1536),
                ],
            ),
            // 12.9-inch iPad Pro: 3/4 is 2048x1536, already 4:3.
            (
                (2048, 2732),
                6,
                &[
                    (2732, 2048),
                    (2048, 1536),
                    (1822, 1366),
                    (1366, 1024),
                    (1094, 820),
                    (800, 600),
                    (2560, 1440),
                    (2560, 1600),
                    (1920, 1080),
                ],
            ),
            // 11-inch iPad Pro M4, portrait.
            (
                (1668, 2420),
                6,
                &[
                    (2420, 1668),
                    (1814, 1250),
                    (1614, 1112),
                    (1210, 834),
                    (970, 668),
                    (870, 600),
                    (1920, 1080),
                    (1920, 1200),
                    (2048, 1536),
                ],
            ),
            // A 4:3 iPad: 800x600 is within 10% of 818x614, so left out.
            (
                (1536, 2048),
                5,
                &[
                    (2048, 1536),
                    (1536, 1152),
                    (1366, 1024),
                    (1024, 768),
                    (818, 614),
                    (1920, 1080),
                    (1920, 1200),
                ],
            ),
        ];
        for ((w, h), same_shape, expected) in cases {
            let sizes = client_sizes(w, h);
            assert_eq!(sizes, expected, "{w}x{h}");
            let (long, short) = sizes[0];
            assert_eq!((long, short), (u32::from(w.max(h)), u32::from(w.min(h))));
            assert!(sizes.len() <= 10, "{w}x{h}: short enough to read");
            for (index, &(width, height)) in sizes.iter().enumerate() {
                assert!(width % 2 == 0 && height % 2 == 0, "{width}x{height}: even");
                assert!(width <= long && height <= short, "{width}x{height} fits");
                assert!(width >= 800 && height >= 600, "{width}x{height} is usable");
                assert!(
                    !sizes[..index].contains(&(width, height)),
                    "{width}x{height} once"
                );
            }
            // The same-shape sizes keep the panel's shape to within a pixel
            // of height, and reach below 700 lines: larger than the panel's
            // own size at twice the scale.
            for &(width, height) in &sizes[1..same_shape] {
                let exact = f64::from(width) * f64::from(short) / f64::from(long);
                assert!(
                    (f64::from(height) - exact).abs() <= 1.0,
                    "{w}x{h}: {width}x{height} vs {exact}"
                );
            }
            let smallest = sizes[same_shape - 1];
            assert!(smallest.1 * 2 < short, "{w}x{h}: {smallest:?}");
            assert!(smallest.1 <= 672, "{w}x{h}: {smallest:?}");
            // Other shapes keep their own floor.
            for &(width, height) in &sizes[same_shape..] {
                assert!(width >= 1024 && height >= 720, "{width}x{height}");
            }
        }
    }

    #[test]
    fn each_size_is_offered_at_the_panels_refresh_and_at_60() {
        let modes = modes_for_client(1488, 2266, 120);
        assert_eq!(modes.len(), 16);
        assert_eq!(sizes(&modes), client_sizes(1488, 2266));
        for (width, height) in client_sizes(1488, 2266) {
            for refresh_hz in [120, 60] {
                let mode = VddMode {
                    width,
                    height,
                    refresh_hz,
                };
                assert!(modes.contains(&mode), "{mode}");
            }
        }
        assert_eq!(modes_for_client(1488, 2266, 60).len(), 8, "no 60 Hz copies");
        assert_eq!(modes[0].to_string(), "2266x1488@120");
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_resolution_chosen_for_an_ipad_is_saved_and_asked_for_on_its_next_connection() {
        let dir = temp_dir("vdd-resolutions-test");
        let path = dir.join(RESOLUTION_RECORD);
        let mini = modes_for_client(1488, 2266, 120);
        let pro = modes_for_client(1668, 2388, 120);
        let mut memory = ResolutionMemory::open(path.clone());
        assert_eq!(
            memory.choices,
            ResolutionChoices::default(),
            "none chosen yet"
        );
        assert_eq!(
            requested_mode(&mini, memory.choices.chosen(7)),
            Some(mini[0])
        );

        assert!(memory.choose(7, &mini, (914, 600)));
        assert!(!memory.choose(7, &mini, (914, 600)), "already chosen");
        assert!(memory.choose(9, &pro, (1920, 1080)));
        memory.save();
        assert!(memory.saver.flush(std::time::Duration::from_secs(10)));

        // The next start of the app, and the next connection of each iPad.
        let mut reopened = ResolutionMemory::open(path.clone());
        let loaded = reopened.choices.clone();
        assert_eq!(loaded, memory.choices);
        let at = |width, height| VddMode {
            width,
            height,
            refresh_hz: 120,
        };
        assert_eq!(requested_mode(&mini, loaded.chosen(7)), Some(at(914, 600)));
        assert_eq!(requested_mode(&pro, loaded.chosen(9)), Some(at(1920, 1080)));
        // Another iPad keeps its own size.
        assert_eq!(
            requested_mode(&mini, loaded.chosen(8)),
            Some(at(2266, 1488))
        );
        // The attached display is in the chosen mode: nothing to set.
        assert_eq!(
            mode_to_set(
                requested_mode(&mini, loaded.chosen(7)),
                (914, 600),
                Some(120),
                None
            ),
            None
        );
        // Windows brought back 800x600: the chosen mode is set.
        assert_eq!(
            mode_to_set(
                requested_mode(&mini, loaded.chosen(7)),
                (800, 600),
                Some(60),
                None
            ),
            Some(at(914, 600))
        );

        // Native forgets the choice.
        assert!(reopened.choose(7, &mini, (2266, 1488)));
        assert_eq!(reopened.choices.chosen(7), None);
        assert!(!reopened.choose(7, &mini, (2266, 1488)));

        // Unreadable: none chosen. No file: nothing saved.
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(ResolutionChoices::load(&path), ResolutionChoices::default());
        let unsaved = ResolutionMemory::default();
        unsaved.save();
        assert!(!unsaved.saver.pending(), "no file: nothing to write");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On a new install an iPad starts at Normal text, whichever way it
    /// stands, and keeps the size with the most room once that is picked.
    /// After an update every iPad stays at its own size.
    #[test]
    fn an_ipad_starts_at_normal_text_only_on_a_new_install() {
        let mini = modes_for_client(1488, 2266, 60);
        let own = (mini[0].width, mini[0].height);
        let [_, normal, bigger] = text_sizes(&sizes(&mini)).unwrap();

        let updated = ResolutionMemory::default();
        assert_eq!(updated.size_for(7, &mini), None);

        let mut memory = ResolutionMemory {
            normal_text: true,
            ..Default::default()
        };
        assert_eq!(memory.size_for(7, &mini), Some(normal));
        let upright = turned(mini.clone(), Orientation::Portrait);
        assert_eq!(memory.size_for(7, &upright), Some((normal.1, normal.0)));
        // No id: a choice could not be kept, so none is made for it.
        assert_eq!(memory.size_for(0, &mini), None);

        for (picked, saved) in [(own, Some(own)), (bigger, Some(bigger)), (normal, None)] {
            assert!(memory.choose(7, &mini, picked));
            assert_eq!(memory.size_for(7, &mini), Some(picked));
            assert_eq!(memory.choices.chosen(7), saved);
        }
        assert_eq!(memory.size_for(8, &mini), Some(normal), "another iPad");
    }

    /// What each saved entry gives the iPad on a PC that can draw the text
    /// sizes at the iPad's own pixels, and what an earlier version reads.
    #[test]
    fn text_sizes_pixels_and_scales_are_told_apart() {
        let mini = modes_for_client(1488, 2266, 60);
        let [own, normal, bigger] = text_sizes(&sizes(&mini)).unwrap();
        let path = temp_dir("vdd-text-sizes-test").join(RESOLUTION_RECORD);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let entry = |(width, height)| format!(r#"{{"width":{width},"height":{height}}}"#);
        let upright = (normal.1, normal.0);
        let earlier = [own, normal, bigger, (1920, 1080), upright];
        let earlier: Vec<_> = (1..)
            .zip(earlier)
            .map(|(device, size)| format!(r#""{device}":{}"#, entry(size)))
            .collect();
        std::fs::write(&path, format!("{{{}}}", earlier.join(","))).unwrap();
        let mut memory = ResolutionMemory::open(path.clone());
        for (device, pick) in [
            (0, None),
            (1, Some(Pick::Exact(own))),
            (2, Some(Pick::Text(TextSize::Normal))),
            (3, Some(Pick::Text(TextSize::Bigger))),
            (4, Some(Pick::Exact((1920, 1080)))),
            (5, Some(Pick::Text(TextSize::Normal))),
            (6, None),
        ] {
            assert_eq!(memory.pick(device, &mini), pick, "iPad {device}");
        }
        memory.normal_text = true;
        assert_eq!(memory.pick(0, &mini), None);
        let starts = Some(Pick::Text(TextSize::Normal));
        assert_eq!(memory.pick(6, &mini), starts);

        assert!(memory.choose_text(1, &mini, TextSize::MoreRoom));
        assert!(!memory.choose_text(1, &mini, TextSize::MoreRoom));
        assert!(memory.choose_text(2, &mini, TextSize::Bigger));
        assert!(memory.choose_text(3, &mini, TextSize::Normal));
        assert_eq!(memory.saved(3), None, "as it starts");
        assert!(memory.choose_exact(4, &mini, normal));
        assert!(!memory.choose_exact(4, &mini, (1, 1)));
        assert!(!memory.choose_text(0, &mini, TextSize::Bigger));
        let three = Some([100, 150, 200]);
        assert!(memory.keep_scale(5, &mini, 175, three));
        assert!(memory.keep_scale(6, &mini, 200, three));
        assert!(!memory.keep_scale(0, &mini, 175, three));
        memory.save();
        assert!(memory.saver.flush(std::time::Duration::from_secs(10)));
        let mut again = ResolutionMemory::open(path.clone());
        assert_eq!(again.choices, memory.choices);
        again.normal_text = true;
        for (device, pick, size) in [
            (1, Pick::Text(TextSize::MoreRoom), Some(own)),
            (2, Pick::Text(TextSize::Bigger), Some(bigger)),
            (3, Pick::Text(TextSize::Normal), None),
            (4, Pick::Exact(normal), Some(normal)),
            (5, Pick::Scale(175), Some(own)),
            (6, Pick::Text(TextSize::Bigger), Some(bigger)),
        ] {
            assert_eq!(again.pick(device, &mini), Some(pick), "iPad {device}");
            assert_eq!(again.choices.chosen(device), size, "an earlier version");
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn earlier_bigger_text_is_its_own_choice_on_the_duo_s_outer_screen_only() {
        for (size, pick) in [
            ((2034, 1398), Pick::DuoBigger),
            ((2670, 1878), Pick::Text(TextSize::Bigger)),
        ] {
            let modes = modes_for_client(size.0, size.1, 60);
            let [_, normal, bigger] = text_sizes(&sizes(&modes)).unwrap();
            let mut memory = ResolutionMemory::default();
            assert!(memory.choose(1, &modes, bigger));
            assert_eq!(memory.pick(1, &modes), Some(pick));
            memory.choose_text(1, &modes, TextSize::Bigger);
            assert_eq!(memory.pick(1, &modes), Some(pick), "chosen already");
            assert_eq!(memory.choices.chosen(1), Some(bigger));
            assert!(memory.choose(1, &modes, normal));
            assert_eq!(memory.pick(1, &modes), Some(Pick::Text(TextSize::Normal)));
        }
    }

    #[test]
    fn a_duo_starts_at_bigger_text_on_a_mac_and_keeps_what_was_chosen() {
        let duo = modes_for_client(2670, 1878, 60);
        let [own, normal, bigger] = text_sizes(&sizes(&duo)).unwrap();
        let mut memory = ResolutionMemory {
            normal_text: true,
            ..Default::default()
        };
        assert_eq!(memory.size_for(7, &duo), Some(normal), "on a PC");
        assert!(memory.choose(7, &duo, own));
        memory.duo_bigger_text = true;
        assert_eq!(memory.size_for(7, &duo), Some(own), "chosen before");
        assert_eq!(memory.size_for(8, &duo), Some(bigger));
        assert!(memory.choose(8, &duo, normal));
        assert_eq!(memory.size_for(8, &duo), Some(normal));
        let ipad = modes_for_client(2420, 1668, 60);
        let [_, normal, _] = text_sizes(&sizes(&ipad)).unwrap();
        assert_eq!(memory.size_for(9, &ipad), Some(normal), "an iPad");
    }

    #[test]
    fn text_sizes_are_the_ipad_s_own_shape_from_most_room_to_biggest_text() {
        for (w, h) in [(2420, 1668), (2752, 2064), (2360, 1640), (2266, 1488)] {
            let offered = client_sizes(w, h);
            let [own, normal, bigger] = text_sizes(&offered).unwrap();
            assert_eq!(own, offered[0]);
            assert!(own.0 > normal.0 && normal.0 > bigger.0, "{w}x{h}");
            for size in [normal, bigger] {
                let same =
                    f64::from(size.0) * f64::from(own.1) / (f64::from(size.1) * f64::from(own.0));
                assert!((same - 1.0).abs() < 0.01, "{size:?} of {own:?}");
            }
        }
        assert_eq!(text_sizes(&[(1024, 768)]), None);
        assert_eq!(text_sizes(&[]), None);
    }

    /// A size chosen in the app that the list no longer offers gives way to
    /// the panel's own; so does a saved size the driver won't take.
    #[test]
    fn a_saved_resolution_no_longer_offered_falls_back_to_native() {
        let mini = modes_for_client(1488, 2266, 60);
        let mut memory = ResolutionMemory::default();
        assert!(memory.choose(7, &mini, (1700, 1116)));
        let choices = memory.choices;
        // The same iPad id now reports another panel (a restored backup on
        // another model): its list has no 1700x1116.
        let pro = modes_for_client(1668, 2388, 60);
        assert_eq!(requested_mode(&pro, choices.chosen(7)), Some(pro[0]));
        // No list at all (size unknown): the driver's default.
        assert_eq!(
            requested_mode(&default_modes(), choices.chosen(7)),
            Some(default_modes()[0])
        );
        assert_eq!(requested_mode(&[], choices.chosen(7)), None);
        // Settling: the saved size, then the panel's own.
        let saved = requested_mode(&mini, choices.chosen(7)).unwrap();
        assert_eq!(modes_to_try(saved, &mini), [saved, mini[0]]);
        assert_eq!(modes_to_try(mini[0], &mini), [mini[0]]);
        assert_eq!(modes_to_try(saved, &[]), [saved]);
        // Turned, the panel's own the same way up; never the other one.
        let upright = turned(vec![saved, mini[0]], Orientation::Portrait);
        for list in [
            both_ways(mini.clone()),
            both_ways(turned(mini.clone(), Orientation::Portrait)),
        ] {
            assert_eq!(modes_to_try(upright[0], &list), upright);
            assert_eq!(modes_to_try(saved, &list), [saved, mini[0]]);
        }
    }

    static GATE: (std::sync::Mutex<bool>, std::sync::Condvar) =
        (std::sync::Mutex::new(false), std::sync::Condvar::new());

    /// A disk that writes only once the test lets it.
    fn gated_write(path: &Path, text: &str) -> io::Result<()> {
        let mut open = GATE.0.lock().unwrap();
        while !*open {
            open = GATE.1.wait(open).unwrap();
        }
        drop(open);
        write_record(path, text)
    }

    /// Review r10: saving hands the content to the writer's thread and
    /// returns; the latest content is the one written; a flush waits for it.
    #[test]
    fn the_record_is_written_off_the_calling_thread() {
        let dir = temp_dir("vdd-resolutions-saver-test");
        let path = dir.join(RESOLUTION_RECORD);
        let saver = std::sync::Arc::new(RecordSaver::with_writer(gated_write));
        let started = std::time::Instant::now();
        saver.queue(path.clone(), "first".into());
        saver.queue(path.clone(), "second".into());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(
            saver.pending() && !path.exists(),
            "nothing written by the caller"
        );
        *GATE.0.lock().unwrap() = true;
        GATE.1.notify_all();
        assert!(saver.flush(std::time::Duration::from_secs(10)));
        assert!(!saver.pending());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    static FAILED_ONCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    fn fails_once(path: &Path, text: &str) -> io::Result<()> {
        if FAILED_ONCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            return Err(io::Error::other("the disk said no"));
        }
        write_record(path, text)
    }

    fn always_fails(_: &Path, _: &str) -> io::Result<()> {
        Err(io::Error::other("the disk said no"))
    }

    /// Review r11: a write that fails is kept and tried again: at quit, and
    /// with newer content, which replaces it.
    #[test]
    fn a_failed_record_write_is_tried_again_until_the_newest_is_on_disk() {
        let dir = temp_dir("vdd-resolutions-retry-test");
        let path = dir.join(RESOLUTION_RECORD);
        let saver = std::sync::Arc::new(RecordSaver::with_writer(fails_once));
        saver.queue(path.clone(), "first".into());
        let start = std::time::Instant::now();
        while FAILED_ONCE.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            assert!(start.elapsed() < std::time::Duration::from_secs(10));
            std::thread::yield_now();
        }
        assert!(saver.pending(), "kept after the failure");
        saver.queue(path.clone(), "second".into());
        assert!(saver.flush(std::time::Duration::from_secs(10)));
        assert!(!saver.pending());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review r11: a write that keeps failing is reported at quit, not
    /// taken for written.
    #[test]
    fn a_record_that_never_reaches_the_disk_is_reported_at_quit() {
        let dir = temp_dir("vdd-resolutions-refused-test");
        let saver = std::sync::Arc::new(RecordSaver::with_writer(always_fails));
        saver.queue(dir.join(RESOLUTION_RECORD), "never".into());
        assert!(!saver.flush(std::time::Duration::from_millis(300)));
        assert!(saver.pending());
    }

    #[test]
    fn offered_sizes_read_as_a_short_list_for_the_log() {
        assert_eq!(
            sizes_text(&[(1920, 1080), (1600, 1200)]),
            "1920x1080 1600x1200"
        );
        assert_eq!(sizes_text(&[]), "");
    }

    /// Review r6, r12: an entry of the saved file becomes a choice only if
    /// an encoder can take its size (even sides, 800x600 to 8192 wide, or
    /// the same turned for Portrait) and it was chosen in the app: one an earlier build kept from
    /// Windows' display settings (`"windows": true`) is dropped, the rest of
    /// the file kept. An unreadable file means none chosen.
    #[test]
    fn only_usable_app_choices_are_loaded() {
        for size in [
            (800, 600),
            (1366, 768),
            (2266, 1488),
            (8192, 4320),
            (1488, 2266),
            (600, 800),
        ] {
            assert!(usable_size(size), "{size:?}");
        }
        for size in [
            (915, 601),
            (916, 601),
            (0, 0),
            (798, 600),
            (800, 598),
            (8194, 4320),
            (598, 800),
            (4320, 8194),
        ] {
            assert!(!usable_size(size), "{size:?}");
        }
        let dir = temp_dir("vdd-resolutions-usable-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(RESOLUTION_RECORD);
        std::fs::write(
            &path,
            r#"{"6":{"width":1510,"height":992},"7":{"width":0,"height":0},"8":{"width":800,"height":600,"windows":true},"9":{"width":915,"height":601},"10":{"width":1920,"height":1080,"windows":false}}"#,
        )
        .unwrap();
        let loaded = ResolutionChoices::load(&path);
        assert_eq!(loaded.chosen(6), Some((1510, 992)), "chosen in the app");
        assert_eq!(loaded.chosen(7), None, "0x0 dropped");
        assert_eq!(loaded.chosen(8), None, "a size kept from Windows dropped");
        assert_eq!(loaded.chosen(9), None, "odd dropped");
        assert_eq!(loaded.chosen(10), Some((1920, 1080)));
        let mini = modes_for_client(1488, 2266, 60);
        assert_eq!(requested_mode(&mini, loaded.chosen(8)), Some(mini[0]));
        // Saved again, without the dropped entries.
        let text = serde_json::to_string(&loaded).unwrap();
        assert_eq!(
            text,
            r#"{"6":{"width":1510,"height":992},"10":{"width":1920,"height":1080}}"#
        );
        std::fs::write(&path, "{\"7\":").unwrap();
        assert_eq!(ResolutionChoices::load(&path), ResolutionChoices::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The file the driver reads for a connected iPad: every offered mode,
    /// and all it held before (one monitor, the refresh rate, the cursor
    /// block, the pinned card).
    #[test]
    fn the_drivers_file_for_an_ipad_lists_its_sizes_and_keeps_the_rest() {
        let dir = temp_dir("vdd-settings-modes-test");
        let path = dir.join("vdd_settings.xml");
        let record = dir.join("vdd-pin.txt");
        let modes = modes_for_client(1488, 2266, 120);
        let card = "NVIDIA GeForce RTX 4070 Ti";
        let outcome = write_with_pin(&path, &record, true, &modes, Some(card)).expect("write");
        assert_eq!(outcome, PinOutcome::Named);
        let xml = std::fs::read_to_string(&path).unwrap();
        assert_eq!(xml, render(&modes, Some(card)));
        assert!(xml.contains("<count>1</count>"));
        assert!(xml.contains("<g_refresh_rate>120</g_refresh_rate>"));
        assert_eq!(named_gpu(&xml), Ok(Some(card.to_string())));
        assert_eq!(cursor_set_by(&xml), hardware(128, 128));
        assert!(xml.contains(CURSOR));
        // What 0.3.4 offered is still there.
        for (width, height, refresh) in [(2266, 1488, 120), (2266, 1488, 60), (1920, 1080, 60)] {
            assert!(xml.contains(&format!(
                "<width>{width}</width>\n            <height>{height}</height>\n            \
                 <refresh_rate>{refresh}</refresh_rate>"
            )));
        }
        assert_eq!(xml.matches("<resolution>").count(), 16);
        for (width, height) in client_sizes(1488, 2266) {
            assert!(xml.contains(&format!(
                "<width>{width}</width>\n            <height>{height}</height>"
            )));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_screen_slower_than_its_ipad_is_set_to_the_ipads_rate() {
        let fast = modes_for_client(1668, 2420, 120)[0];
        let usual = modes_for_client(1668, 2420, 60)[0];
        let size = (2420, 1668);
        let set = |mode, hz, refused| mode_to_set(Some(mode), size, hz, refused);
        assert_eq!(set(fast, Some(60), None), Some(fast));
        assert_eq!(set(fast, Some(59), None), Some(fast));
        // Right as it is: 119.88 Hz and 59.94 Hz, as Windows gives them.
        for (mode, hz) in [(fast, 120), (fast, 119), (usual, 60), (usual, 59)] {
            assert_eq!(set(mode, Some(hz), None), None, "{hz}");
        }
        // Faster than the iPad needs.
        assert_eq!(set(usual, Some(120), None), None);
        // Windows doesn't say, or names no rate.
        for hz in [None, Some(0), Some(1)] {
            assert_eq!(set(fast, hz, None), None, "{hz:?}");
        }
        // Refused before: not at every start. Another size is tried.
        assert_eq!(set(fast, Some(60), Some(fast)), None);
        assert_eq!(
            mode_to_set(Some(fast), (800, 600), Some(60), Some(fast)),
            Some(fast)
        );
        assert_eq!(set(fast, Some(60), Some(usual)), Some(fast));
    }

    #[test]
    fn a_second_screen_at_another_size_is_set_to_the_requested_mode() {
        let ipad = modes_for_client(1668, 2420, 120)[0];
        // Windows restored the 800x600 it saved the first time.
        let set = |requested, attached| mode_to_set(requested, attached, Some(120), None);
        assert_eq!(set(Some(ipad), (800, 600)), Some(ipad));
        assert_eq!(set(Some(ipad), (2420, 1668)), None);
        // Matching is off: the size is the user's.
        assert_eq!(set(None, (800, 600)), None);
        assert_eq!(
            default_modes(),
            [VddMode {
                width: 1920,
                height: 1080,
                refresh_hz: 60
            }]
        );
    }

    #[test]
    fn without_the_ipads_mode_the_largest_size_that_fits_is_used() {
        // The driver's own list, as its installer leaves it.
        let vendor = [
            (800, 600),
            (1366, 768),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
        ];
        let ipad = |w, h| VddMode {
            width: w,
            height: h,
            refresh_hz: 60,
        };
        assert_eq!(best_offered(ipad(2048, 1536), &vendor), Some((1920, 1080)));
        assert_eq!(best_offered(ipad(2752, 2064), &vendor), Some((2560, 1440)));
        assert_eq!(best_offered(ipad(640, 480), &vendor), None);
    }

    /// Portrait offers the same sizes as Landscape, in the same order, each
    /// standing on its short side: the iPad's own size first, then the
    /// smaller ones at its shape down to 600x800, then the common shapes
    /// (1080x1920 among them), at the panel's refresh rate and 60 Hz.
    #[test]
    fn portrait_offers_the_landscape_sizes_turned_tall() {
        for (w, h, hz) in [(1668, 2420, 120), (1488, 2266, 60), (1640, 2360, 60)] {
            let landscape = modes_for_client(w, h, hz);
            let portrait = turned(modes_for_client(w, h, hz), Orientation::Portrait);
            assert_eq!(portrait.len(), landscape.len());
            for (tall, wide) in portrait.iter().zip(&landscape) {
                assert_eq!((tall.width, tall.height), (wide.height, wide.width));
                assert_eq!(tall.refresh_hz, wide.refresh_hz);
                assert!(tall.height > tall.width, "{tall}");
                assert!(usable_size((tall.width, tall.height)), "{tall}");
            }
            assert_eq!(
                (portrait[0].width, portrait[0].height),
                (u32::from(w.min(h)) & !1, u32::from(w.max(h)) & !1),
                "the iPad's own size, upright"
            );
        }
        let portrait = sizes(&turned(
            modes_for_client(1488, 2266, 60),
            Orientation::Portrait,
        ));
        assert_eq!(
            portrait,
            client_sizes(1488, 2266)
                .into_iter()
                .map(|(w, h)| (h, w))
                .collect::<Vec<_>>()
        );
        assert!(portrait.contains(&(1080, 1920)), "{portrait:?}");
        assert!(portrait.iter().all(|&(w, h)| w >= 600 && h >= 800));
        assert_eq!(
            turned(default_modes(), Orientation::Portrait),
            vec![VddMode {
                width: 1080,
                height: 1920,
                refresh_hz: 60
            }]
        );
    }

    /// The driver gets every size both ways up, the way picked first: it
    /// offers Windows the first one as the one it prefers.
    #[test]
    fn the_driver_is_given_every_size_both_ways_up() {
        for (w, h, hz) in [(1668, 2420, 120), (1488, 2266, 60), (0, 0, 0)] {
            let landscape = modes_for_client(w, h, hz);
            let portrait = turned(landscape.clone(), Orientation::Portrait);
            let list = both_ways(landscape.clone());
            assert_eq!(list, [landscape.clone(), portrait.clone()].concat());
            assert_eq!(both_ways(portrait.clone()), [portrait, landscape].concat());
            let xml = render(&list, None);
            for mode in &list {
                let size = format!(
                    "<width>{}</width>\n            <height>{}</height>\n            \
                     <refresh_rate>{}</refresh_rate>",
                    mode.width, mode.height, mode.refresh_hz
                );
                assert_eq!(xml.matches(&size).count(), 1, "{mode}");
            }
        }
    }

    /// Landscape is the default and leaves the mode list exactly as it was.
    #[test]
    fn landscape_is_the_default_and_changes_nothing() {
        assert_eq!(Orientation::default(), Orientation::Landscape);
        for (w, h, hz) in [(1668, 2420, 120), (0, 0, 0)] {
            assert_eq!(
                turned(modes_for_client(w, h, hz), Orientation::Landscape),
                modes_for_client(w, h, hz)
            );
        }
        assert_eq!(
            serde_json::to_string(&Orientation::Portrait).unwrap(),
            r#""portrait""#
        );
    }

    /// A portrait choice is saved and asked for like a landscape one, and
    /// turning the iPad keeps the size chosen for it, turned with it.
    #[test]
    fn a_chosen_size_is_kept_when_the_ipad_is_turned() {
        let portrait = turned(modes_for_client(1488, 2266, 60), Orientation::Portrait);
        let smaller = (portrait[2].width, portrait[2].height);
        let mut memory = ResolutionMemory::default();
        assert!(memory.choose(7, &portrait, smaller));
        let choices = memory.choices;
        assert_eq!(
            requested_mode(&portrait, choices.chosen(7)).map(|m| (m.width, m.height)),
            Some(smaller)
        );
        let landscape = modes_for_client(1488, 2266, 60);
        assert_eq!(
            requested_mode(&landscape, choices.chosen(7)).map(|m| (m.width, m.height)),
            Some((smaller.1, smaller.0))
        );
        let dir = temp_dir("vdd-resolutions-portrait-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(RESOLUTION_RECORD);
        std::fs::write(&path, serde_json::to_string(&choices).unwrap()).unwrap();
        assert_eq!(ResolutionChoices::load(&path).chosen(7), Some(smaller));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn odd_dimensions_are_evened_for_420_encoders() {
        let modes = modes_for_client(1667, 2421, 60);
        assert_eq!(modes[0].width, 2420);
        assert_eq!(modes[0].height, 1666);
    }

    #[test]
    fn nonsense_panels_still_yield_the_safety_mode() {
        let modes = modes_for_client(0, 0, 0);
        assert_eq!(
            modes,
            vec![VddMode {
                width: 1920,
                height: 1080,
                refresh_hz: 60
            }]
        );
        // The largest panel a client can report.
        let sizes = client_sizes(u16::MAX, u16::MAX);
        assert_eq!(sizes[0], (65534, 65534));
        assert_eq!(sizes[3], (32766, 32766));
    }

    #[test]
    fn render_produces_the_driver_schema() {
        let xml = render(&modes_for_client(1668, 2420, 120), None);
        assert!(!xml.contains("<gpu>"), "the driver chooses without a name");
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>"));
        assert!(xml.contains("<vdd_settings>"));
        assert!(xml.contains("<count>1</count>"));
        assert!(xml.contains("<g_refresh_rate>120</g_refresh_rate>"));
        assert!(xml.contains(
            "<width>2420</width>\n            <height>1668</height>\n            \
             <refresh_rate>120</refresh_rate>"
        ));
        assert!(xml.ends_with("</vdd_settings>\n"));
        assert_ne!(
            cursor_set_by(&xml),
            DriverCursor::Unknown,
            "the second screen's pointer is reported apart"
        );
        assert!(xml.contains(
            "    <cursor>\n        <HardwareCursor>true</HardwareCursor>\n        \
             <CursorMaxY>128</CursorMaxY>\n        <CursorMaxX>128</CursorMaxX>\n        \
             <AlphaCursorSupport>true</AlphaCursorSupport>\n        \
             <XorCursorSupportLevel>2</XorCursorSupportLevel>\n    </cursor>\n</vdd_settings>"
        ));
    }

    /// A settings file with this cursor block.
    fn with_cursor(block: &str) -> String {
        format!("<?xml version=\"1.0\"?>\n<vdd_settings><monitors><count>1</count></monitors><cursor>{block}</cursor></vdd_settings>")
    }

    fn hardware(max_x: u32, max_y: u32) -> DriverCursor {
        DriverCursor::Hardware(CursorCaps {
            max_x,
            max_y,
            alpha: true,
            xor: 2,
        })
    }

    /// The driver turns its hardware cursor on only when the file says so;
    /// a file from before this version, or the vendor's with it off, keeps
    /// the pointer in the second screen's picture. Read as the driver reads
    /// it: comments don't count, only the text `true` does, and numbers as
    /// `std::stoi` reads them.
    #[test]
    fn the_cursor_is_read_as_the_driver_reads_it() {
        assert_eq!(cursor_set_by(VENDOR), DriverCursor::Software);
        let v032 = render(&modes_for_client(1668, 2420, 60), None).replace(CURSOR, "");
        assert_eq!(cursor_set_by(&v032), DriverCursor::Software);
        let caps = "<CursorMaxX>128</CursorMaxX><CursorMaxY>128</CursorMaxY><AlphaCursorSupport>true</AlphaCursorSupport>";
        for (text, on) in [
            ("true", true),
            (" true", false),
            ("1", false),
            ("false", false),
            ("TRUE", false),
        ] {
            let xml = with_cursor(&format!("<HardwareCursor>{text}</HardwareCursor>{caps}"));
            assert_eq!(cursor_set_by(&xml) == hardware(128, 128), on, "{text:?}");
        }
        let commented = format!("<vdd_settings><!-- <HardwareCursor>true</HardwareCursor> --><cursor><HardwareCursor>false</HardwareCursor>{caps}</cursor></vdd_settings>");
        assert_eq!(
            cursor_set_by(&commented),
            DriverCursor::Software,
            "a commented-out line is not a setting"
        );
        let first_wins = format!("<vdd_settings><HardwareCursor>false</HardwareCursor><HardwareCursor>true</HardwareCursor>{caps}</vdd_settings>");
        assert_eq!(cursor_set_by(&first_wins), DriverCursor::Software);
        let blank_skipped = format!("<vdd_settings><HardwareCursor> </HardwareCursor><HardwareCursor>true</HardwareCursor>{caps}</vdd_settings>");
        assert_eq!(
            cursor_set_by(&blank_skipped),
            hardware(128, 128),
            "white space alone is not text to XmlLite"
        );
        assert_eq!(
            cursor_set_by("<vdd_settings><HardwareCursor>true</vdd_settings>"),
            DriverCursor::Unknown,
            "not well-formed"
        );
        for (x, y, cursor) in [
            ("64", "64", hardware(64, 64)),
            ("256", "256", hardware(256, 256)),
            (" 96px", "+48", hardware(96, 48)),
            ("0", "128", DriverCursor::Unknown),
            ("-64", "128", DriverCursor::Unknown),
            ("big", "128", DriverCursor::Unknown),
            ("99999999999", "128", DriverCursor::Unknown),
        ] {
            let xml = with_cursor(&format!("<HardwareCursor>true</HardwareCursor><CursorMaxX>{x}</CursorMaxX><CursorMaxY>{y}</CursorMaxY><AlphaCursorSupport>true</AlphaCursorSupport>"));
            assert_eq!(cursor_set_by(&xml), cursor, "{x:?} x {y:?}");
        }
        let missing = with_cursor("<HardwareCursor>true</HardwareCursor><CursorMaxX>64</CursorMaxX><AlphaCursorSupport>true</AlphaCursorSupport>");
        assert_eq!(
            cursor_set_by(&missing),
            DriverCursor::Unknown,
            "a missing size reads as -1"
        );
        let no_alpha = with_cursor("<HardwareCursor>true</HardwareCursor><CursorMaxX>64</CursorMaxX><CursorMaxY>64</CursorMaxY><AlphaCursorSupport>false</AlphaCursorSupport>");
        assert_eq!(
            cursor_set_by(&no_alpha),
            DriverCursor::Unknown,
            "not every pointer type"
        );
        for (level, cursor) in [
            ("1", DriverCursor::Unknown),
            ("0", DriverCursor::Unknown),
            (
                "3",
                DriverCursor::Hardware(CursorCaps {
                    max_x: 64,
                    max_y: 64,
                    alpha: true,
                    xor: 3,
                }),
            ),
            ("7", hardware(64, 64)),
        ] {
            let xml = with_cursor(&format!("<HardwareCursor>true</HardwareCursor><CursorMaxX>64</CursorMaxX><CursorMaxY>64</CursorMaxY><AlphaCursorSupport>true</AlphaCursorSupport><XorCursorSupportLevel>{level}</XorCursorSupportLevel>"));
            assert_eq!(cursor_set_by(&xml), cursor, "XOR level {level}");
        }
    }

    #[test]
    fn this_hosts_file_gives_a_128_px_cursor_that_takes_every_pointer_type() {
        let xml = render(&modes_for_client(1668, 2420, 60), None);
        assert_eq!(cursor_set_by(&xml), hardware(128, 128));
        assert_eq!(starting_cursor(Some(&xml), true, false), hardware(128, 128));
        assert_eq!(
            starting_cursor(Some(&xml), true, true),
            DriverCursor::Unknown,
            "the driver's registry key overrides the file"
        );
        assert_eq!(
            starting_cursor(None, true, false),
            DriverCursor::Unknown,
            "no file read"
        );
    }

    /// Review r5: whether the driver reads `<cursor>` comes from the
    /// installer's version, which may not be the running driver's. An old
    /// or unreadable version is Unknown, never Software: the pointer is
    /// then handled as in 0.3.4, which for a truly old driver gives the
    /// same picture.
    #[test]
    fn a_driver_version_that_doesnt_read_the_cursor_is_unknown_not_software() {
        let xml = render(&modes_for_client(1668, 2420, 60), None);
        for version in ["24.10.16", "23.12.2", "24.10", "beta", ""] {
            let reads = driver_reads_cursor(version);
            assert!(!reads, "{version:?}");
            assert_eq!(
                starting_cursor(Some(&xml), reads, false),
                DriverCursor::Unknown,
                "{version:?}"
            );
            assert_eq!(
                starting_cursor(Some(VENDOR), reads, false),
                DriverCursor::Unknown,
                "{version:?}"
            );
        }
        assert_eq!(
            starting_cursor(Some(VENDOR), true, false),
            DriverCursor::Software,
            "only the file a driver that reads it started with says Software"
        );
    }

    /// Review r5: XmlLite expands character and entity references into a
    /// setting's text; quick-xml reports them apart, so a setting with one
    /// is not known.
    #[test]
    fn a_reference_inside_a_cursor_setting_is_unknown() {
        let caps = "<CursorMaxX>64</CursorMaxX><CursorMaxY>64</CursorMaxY><AlphaCursorSupport>true</AlphaCursorSupport>";
        for setting in [
            "<HardwareCursor>&#116;rue</HardwareCursor>",
            "<HardwareCursor>t&#114;ue</HardwareCursor>",
            "<HardwareCursor>tru&#x65;</HardwareCursor>",
        ] {
            let xml = with_cursor(&format!("{setting}{caps}"));
            assert_eq!(cursor_set_by(&xml), DriverCursor::Unknown, "{setting}");
        }
        let size = with_cursor("<HardwareCursor>true</HardwareCursor><CursorMaxX>&#54;4</CursorMaxX><CursorMaxY>64</CursorMaxY><AlphaCursorSupport>true</AlphaCursorSupport>");
        assert_eq!(cursor_set_by(&size), DriverCursor::Unknown);
        let elsewhere = format!(
            "<vdd_settings><gpu><friendlyname>A &amp; B</friendlyname></gpu><cursor><HardwareCursor>true</HardwareCursor>{caps}</cursor></vdd_settings>"
        );
        assert_eq!(
            cursor_set_by(&elsewhere),
            hardware(64, 64),
            "a reference in another setting"
        );
    }

    /// Review r5: the driver reads its settings folder from `VDDPATH`, and
    /// its cursor values first from its registry key. Only a read that
    /// finds nothing leaves the file this host writes in charge; a failed
    /// read could be either.
    #[test]
    fn the_registry_leaves_the_file_in_charge_only_when_it_says_nothing() {
        use RegValue::{Absent, Failed, Present};
        let none = [Absent, Absent, Absent, Absent, Absent];
        assert!(file_in_charge(&Absent, &none));
        for path in [
            r"C:\VirtualDisplayDriver",
            r"C:\VirtualDisplayDriver\",
            r"c:\virtualdisplaydriver",
            r"C:\VIRTUALDISPLAYDRIVER\\",
        ] {
            assert!(file_in_charge(&Present(path.into()), &none), "{path:?}");
        }
        for path in [
            r"D:\VirtualDisplayDriver",
            r"C:\VirtualDisplayDriver\sub",
            "",
            r"C:\VirtualDisplayDriver2",
        ] {
            assert!(!file_in_charge(&Present(path.into()), &none), "{path:?}");
        }
        assert!(!file_in_charge(&Failed, &none), "VDDPATH unreadable");
        for at in 0..none.len() {
            for value in [Present(String::new()), Failed] {
                let mut cursor = none.clone();
                cursor[at] = value.clone();
                assert!(
                    !file_in_charge(&Absent, &cursor),
                    "{} {value:?}",
                    REGISTRY_CURSOR_VALUES[at]
                );
            }
        }
    }

    /// Review r4: what the running driver does with the pointer is tied to
    /// its start (boot and device arrival), kept on disk.
    #[test]
    fn the_cursor_record_belongs_to_one_start_of_the_driver() {
        let dir = std::env::temp_dir().join(format!("vdd-cursor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CURSOR_RECORD);
        let start = |arrival| DriverInstance {
            boot_id: 205,
            arrival,
        };
        let run = |arrival| DriverRun::Running(start(arrival));
        let save = |path: &Path, record: &CursorRecord| {
            let mut memory = CursorMemory::open(path.to_path_buf());
            memory.note(record.clone());
            assert!(memory.saver.flush(std::time::Duration::from_secs(10)));
        };
        let ours = render(&modes_for_client(1668, 2420, 60), None);
        let cursor = starting_cursor(Some(&ours), true, false);

        // Enable from off: the driver started with the file just written.
        let record = record_after_enable(DriverRun::Off, run(10), Some(&ours), cursor).unwrap();
        assert_eq!(record.cursor, hardware(128, 128));
        assert_eq!(record.settings_sha256.len(), 64);
        save(&path, &record);
        assert_eq!(
            running_cursor(load_record(&path).as_ref(), run(10)),
            hardware(128, 128)
        );

        // AlreadyDone with a matching record: the driver kept what it read,
        // whatever the file says now.
        let vendor = starting_cursor(Some(VENDOR), true, false);
        assert_eq!(
            record_after_enable(run(10), run(10), Some(VENDOR), vendor),
            None
        );
        assert_eq!(
            running_cursor(load_record(&path).as_ref(), run(10)),
            hardware(128, 128)
        );

        // AlreadyDone with a changed arrival: someone else restarted it.
        assert_eq!(
            running_cursor(load_record(&path).as_ref(), run(11)),
            DriverCursor::Unknown
        );

        // Relaunch: a new host reads the record from disk. Same start, same
        // answer; after a reboot the same arrival counts for nothing; with
        // no record, the driver off, or a failed read, nothing is known.
        let relaunched = load_record(&path);
        assert_eq!(
            running_cursor(relaunched.as_ref(), run(10)),
            hardware(128, 128)
        );
        let rebooted = DriverInstance {
            boot_id: 206,
            arrival: 10,
        };
        assert_eq!(
            running_cursor(relaunched.as_ref(), DriverRun::Running(rebooted)),
            DriverCursor::Unknown
        );
        assert_eq!(running_cursor(None, run(10)), DriverCursor::Unknown);
        for state in [DriverRun::Off, DriverRun::Unreadable] {
            assert_eq!(
                running_cursor(relaunched.as_ref(), state),
                DriverCursor::Unknown
            );
        }

        // Enables from off with the user's own caps of 64 and then 256:
        // each start keeps its own.
        for (arrival, max) in [(12, 64), (13, 256)] {
            let users = with_cursor(&format!("<HardwareCursor>true</HardwareCursor><CursorMaxX>{max}</CursorMaxX><CursorMaxY>{max}</CursorMaxY><AlphaCursorSupport>true</AlphaCursorSupport>"));
            let cursor = starting_cursor(Some(&users), true, false);
            let record =
                record_after_enable(DriverRun::Off, run(arrival), Some(&users), cursor).unwrap();
            save(&path, &record);
            let running = running_cursor(load_record(&path).as_ref(), run(arrival));
            assert_eq!(running, hardware(max, max));
            let DriverCursor::Hardware(caps) = running else {
                unreachable!()
            };
            assert!(caps.takes((max, max)));
            assert!(!caps.takes((max + 1, 1)));
        }

        // A start with a file that leaves the cursor off is kept as such.
        let record = record_after_enable(DriverRun::Off, run(14), Some(VENDOR), vendor).unwrap();
        assert_eq!(record.cursor, DriverCursor::Software);
        // A driver that is not running after the Enable keeps no record.
        for after in [DriverRun::Off, DriverRun::Unreadable] {
            assert_eq!(
                record_after_enable(DriverRun::Off, after, Some(&ours), cursor),
                None
            );
        }
        // A damaged record is no record.
        std::fs::write(&path, "{").unwrap();
        assert_eq!(load_record(&path), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The second screen comes up while the disk stands still: the start is
    /// known at once, and on disk by the time the app has quit. A host
    /// relaunched after a crash before that finds an earlier start's record,
    /// and takes the pointer for unknown.
    #[test]
    fn a_driver_start_is_known_before_it_is_on_disk() {
        static DISK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        fn waits(path: &Path, text: &str) -> io::Result<()> {
            let _disk = DISK.lock();
            write_record(path, text)
        }
        let dir = temp_dir("vdd-cursor-background-test");
        let path = dir.join(CURSOR_RECORD);
        let started = |arrival| CursorRecord {
            instance: DriverInstance {
                boot_id: 205,
                arrival,
            },
            settings_sha256: String::new(),
            cursor: hardware(128, 128),
        };
        let pointer = |memory: &CursorMemory, arrival| {
            let running = DriverRun::Running(started(arrival).instance);
            running_cursor(memory.record().as_ref(), running)
        };
        let mut memory = CursorMemory {
            saver: std::sync::Arc::new(RecordSaver::with_writer(waits)),
            ..CursorMemory::open(path.clone())
        };
        memory.note(started(10));
        assert!(memory.saver.flush(std::time::Duration::from_secs(10)));

        let disk = DISK.lock();
        memory.note(started(11));
        assert_eq!(pointer(&memory, 11), hardware(128, 128));
        assert_eq!(load_record(&path), Some(started(10)), "not written yet");
        let relaunched = CursorMemory::open(path.clone());
        assert_eq!(pointer(&relaunched, 11), DriverCursor::Unknown);

        drop(disk);
        assert!(memory.saver.flush(std::time::Duration::from_secs(10)));
        assert_eq!(pointer(&relaunched, 11), hardware(128, 128));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review r5: only a driver seen off before the Enable started in it.
    /// A failed read before it, or one that was running (even another
    /// start than after it), may have read another file.
    #[test]
    fn a_record_is_kept_only_for_a_driver_seen_off_before_the_enable() {
        let run = |arrival| {
            DriverRun::Running(DriverInstance {
                boot_id: 205,
                arrival,
            })
        };
        let ours = render(&modes_for_client(1668, 2420, 60), None);
        let cursor = starting_cursor(Some(&ours), true, false);
        assert!(record_after_enable(DriverRun::Off, run(20), Some(&ours), cursor).is_some());
        for before in [DriverRun::Unreadable, run(20), run(19)] {
            assert_eq!(
                record_after_enable(before, run(20), Some(&ours), cursor),
                None,
                "{before:?}"
            );
        }
    }

    #[test]
    fn only_drivers_that_read_the_cursor_block_are_trusted_with_it() {
        for (version, reads) in [
            ("25.05.03", true),
            ("24.10.27", true),
            ("24.12.24", true),
            ("26.12.3.103", true),
            // The package the 25.05.03 setup installs.
            ("23.40.36.27", false),
            ("24.10.16", false),
            ("23.12.2", false),
            ("24.10", false),
            ("", false),
            ("beta", false),
        ] {
            assert_eq!(driver_reads_cursor(version), reads, "{version:?}");
        }
    }

    /// The registration stays 25.05.03 when Setup updates the package.
    #[test]
    fn the_release_is_the_packages_own_version_when_it_names_one() {
        let release = |package: Option<&str>, setup: Option<&str>| {
            release_of(package.map(String::from), setup.map(String::from))
        };
        let (old, new) = (Some("23.40.36.27"), Some("26.12.3.103"));
        let setup = Some("25.05.03");
        assert_eq!(release(new, setup).as_deref(), new, "updated");
        assert_eq!(release(new, None).as_deref(), new, "Setup's own install");
        assert_eq!(release(old, setup).as_deref(), setup, "not updated");
        assert_eq!(release(None, setup).as_deref(), setup, "no device read");
        assert_eq!(release(None, None), None);
    }

    #[test]
    fn render_names_the_main_screens_graphics_card() {
        let xml = render(
            &modes_for_client(1668, 2420, 120),
            Some("Intel(R) Iris(R) Xe Graphics"),
        );
        assert!(xml.contains(
            "    <gpu>\n        <friendlyname>Intel(R) Iris(R) Xe Graphics</friendlyname>\n    </gpu>\n"
        ));
        // Before the modes, as in the driver's own file.
        assert!(xml.find("<gpu>") < xml.find("<resolutions>"));
        let xml = render(&modes_for_client(1668, 2420, 60), Some("A&B <GPU>"));
        assert!(xml.contains("<friendlyname>A&amp;B &lt;GPU&gt;</friendlyname>"));
    }

    /// The vendor's own file, as its installer leaves it (shortened).
    const VENDOR: &str = "<?xml version='1.0' encoding='utf-8'?>\r\n<vdd_settings>\r\n    <monitors>\r\n        <count>1</count>\r\n    </monitors>\r\n    <gpu>\r\n        <friendlyname>default</friendlyname>\r\n    </gpu>\r\n\t<global>\r\n\t\t<g_refresh_rate>60</g_refresh_rate>\r\n\t</global>\r\n\t<logging>\r\n\t\t<logging>true</logging>\r\n\t</logging>\r\n</vdd_settings>\r\n";

    /// Adapters in DXGI order, as (description, vendor:device, outputs).
    fn cards(list: &[(&str, (u32, u32), u32)]) -> Vec<crate::vdd_snapshot::Adapter> {
        list.iter()
            .enumerate()
            .map(
                |(index, &(name, (vendor_id, device_id), outputs))| crate::vdd_snapshot::Adapter {
                    luid: 0x1000 + index as u64,
                    description: name.into(),
                    vendor_id,
                    device_id,
                    driver: String::new(),
                    outputs,
                },
            )
            .collect()
    }

    #[test]
    fn the_main_screens_card_is_pinned_unless_its_name_is_shared() {
        let hybrid = cards(&[
            ("Intel(R) Iris(R) Xe Graphics", (0x8086, 0x46a6), 1),
            ("NVIDIA GeForce RTX 3050 Ti Laptop GPU", (0x10de, 0x25a0), 0),
        ]);
        assert_eq!(
            gpu_to_pin(Some("Intel(R) Iris(R) Xe Graphics"), &hybrid),
            Ok("Intel(R) Iris(R) Xe Graphics")
        );
        // A 0.3.1 host listed "AMD Radeon 780M Graphics" twice; the driver
        // would take whichever it enumerates first.
        let twins = cards(&[
            ("AMD Radeon 780M Graphics", (0x1002, 0x15bf), 0),
            ("AMD Radeon 780M Graphics", (0x1002, 0x15bf), 0),
        ]);
        assert!(gpu_to_pin(Some("AMD Radeon 780M Graphics"), &twins).is_err());
        assert!(gpu_to_pin(None, &hybrid).is_err());
        assert!(gpu_to_pin(Some(""), &hybrid).is_err());
    }

    /// An Intel HD 630 + GTX 1050 laptop on 0.3.2 listed its Intel card
    /// twice with the virtual display off. Only the first drives the panel,
    /// and the driver takes the first match, so the name is pinned.
    #[test]
    fn a_card_listed_twice_is_pinned_when_only_the_first_drives_a_screen() {
        const INTEL: &str = "Intel(R) HD Graphics 630";
        let listed = |outputs: [u32; 2]| {
            cards(&[
                (INTEL, (0x8086, 0x591b), outputs[0]),
                ("NVIDIA GeForce GTX 1050", (0x10de, 0x1c8d), 0),
                (INTEL, (0x8086, 0x591b), outputs[1]),
            ])
        };
        assert_eq!(gpu_to_pin(Some(INTEL), &listed([1, 0])), Ok(INTEL));
        // The driver would find the one without screens first.
        assert!(gpu_to_pin(Some(INTEL), &listed([0, 1])).is_err());
        // Both drive screens, or neither is known to: no telling which.
        assert!(gpu_to_pin(Some(INTEL), &listed([1, 1])).is_err());
        assert!(gpu_to_pin(Some(INTEL), &listed([0, 0])).is_err());
        // The driver matches names ignoring case, so a listing in another
        // case is the same card.
        assert!(gpu_to_pin(Some("intel(r) hd graphics 630"), &listed([0, 1])).is_err());
        // The duplicate does not stop a pin to the other card.
        assert_eq!(
            gpu_to_pin(Some("NVIDIA GeForce GTX 1050"), &listed([1, 0])),
            Ok("NVIDIA GeForce GTX 1050")
        );
    }

    #[test]
    fn with_matching_off_only_the_gpu_name_changes() {
        let pinned = with_gpu(VENDOR, "Intel(R) Iris(R) Xe Graphics").unwrap();
        assert_eq!(
            pinned,
            VENDOR.replace(
                "<friendlyname>default</friendlyname>",
                "<friendlyname>Intel(R) Iris(R) Xe Graphics</friendlyname>"
            )
        );
        // A file without a <gpu> element gets one under the root.
        let bare = "<vdd_settings>\n    <monitors>\n        <count>1</count>\n    </monitors>\n</vdd_settings>\n";
        assert_eq!(
            with_gpu(bare, "A&B").unwrap(),
            "<vdd_settings>\n    <gpu>\n        <friendlyname>A&amp;B</friendlyname>\n    </gpu>\n    <monitors>\n        <count>1</count>\n    </monitors>\n</vdd_settings>\n"
        );
        assert_eq!(with_gpu("<other/>", "x"), None);
    }

    /// 0.3.2 rewrote the file on every connect without a `<gpu>` element.
    /// After an upgrade, with matching off, only the card is added.
    #[test]
    fn a_file_written_by_0_3_2_gets_the_card_and_keeps_its_modes() {
        let v032 = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<vdd_settings>\n    <monitors>\n        <count>1</count>\n    </monitors>\n    <global>\n        <g_refresh_rate>60</g_refresh_rate>\n    </global>\n    <resolutions>\n        <resolution>\n            <width>2160</width>\n            <height>1620</height>\n            <refresh_rate>60</refresh_rate>\n        </resolution>\n    </resolutions>\n</vdd_settings>\n";
        assert_eq!(
            with_gpu(v032, "Intel(R) HD Graphics 630").as_deref(),
            Some(
                v032.replacen(
                    "<vdd_settings>\n",
                    "<vdd_settings>\n    <gpu>\n        <friendlyname>Intel(R) HD Graphics 630</friendlyname>\n    </gpu>\n",
                    1
                )
                .as_str()
            )
        );
    }

    #[test]
    fn a_name_is_replaced_only_when_this_host_may() {
        use PinChange::*;
        const INTEL: &str = "Intel(R) HD Graphics 630";
        const OTHER: &str = "NVIDIA GeForce GTX 1050";
        let write = || Write(INTEL.to_string());
        // The driver chooses: this host may name a card, owned or not.
        for owned in [false, true] {
            assert_eq!(pin_change(None, Some(INTEL), owned, &[]), write());
        }
        // A card another app or the user named stays on a driver Setup did
        // not install, and is replaced on one it did.
        assert_eq!(
            pin_change(Some(OTHER), Some(INTEL), false, &[]),
            Refuse(NAMED_ELSEWHERE)
        );
        assert_eq!(
            pin_change(Some(OTHER), Some(INTEL), false, &[INTEL]),
            Refuse(NAMED_ELSEWHERE)
        );
        assert_eq!(pin_change(Some(OTHER), Some(INTEL), true, &[]), write());
        // This host's own earlier name, in any case, is replaced.
        assert_eq!(
            pin_change(
                Some("nvidia geforce gtx 1050"),
                Some(INTEL),
                false,
                &[OTHER]
            ),
            write()
        );
        // Already named, ignoring case.
        assert_eq!(
            pin_change(Some("intel(r) hd graphics 630"), Some(INTEL), false, &[]),
            Leave
        );
        // No card to name: this host's earlier name is taken back, anyone
        // else's stays.
        assert_eq!(pin_change(Some(INTEL), None, false, &[INTEL]), Reset);
        assert_eq!(pin_change(Some(INTEL), None, true, &[]), Leave);
        assert_eq!(pin_change(None, None, false, &[INTEL]), Leave);
    }

    #[test]
    fn the_named_card_is_read_back_as_the_driver_reads_it() {
        let file = |name: &str| VENDOR.replace("default", name);
        assert_eq!(named_gpu(VENDOR), Ok(None));
        assert_eq!(named_gpu(&file(" DEFAULT ")), Ok(None));
        assert_eq!(named_gpu(&file("")), Ok(None));
        assert_eq!(named_gpu(&file("A&amp;B")), Ok(Some("A&B".to_string())));
        assert_eq!(named_gpu("<vdd_settings></vdd_settings>"), Ok(None));
        assert!(named_gpu("<other/>").is_err());
    }

    #[test]
    fn apply_pin_records_its_own_name_and_takes_it_back() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        let named = || named_gpu(&std::fs::read_to_string(&path).unwrap()).unwrap();
        const INTEL: &str = "Intel(R) HD Graphics 630";

        // The vendor's file, on a driver another app installed.
        std::fs::write(&path, VENDOR).unwrap();
        assert_eq!(
            apply_pin(&path, &record, false, Some(INTEL)).unwrap(),
            PinOutcome::Named
        );
        assert_eq!(named().as_deref(), Some(INTEL));
        assert_eq!(std::fs::read_to_string(&record).unwrap(), INTEL);
        assert_eq!(
            apply_pin(&path, &record, false, Some(INTEL)).unwrap(),
            PinOutcome::Unchanged
        );
        // The pin is refused later: the name this host wrote goes, and so
        // does the record.
        assert_eq!(
            apply_pin(&path, &record, false, None).unwrap(),
            PinOutcome::Reset
        );
        assert_eq!(named(), None);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("<friendlyname>default</friendlyname>"));
        assert!(!record.exists());

        // A card the user or another app named stays, and is reported.
        let theirs = VENDOR.replace("default", "NVIDIA GeForce GTX 1050");
        std::fs::write(&path, &theirs).unwrap();
        let applied = apply_pin(&path, &record, false, Some(INTEL));
        assert_eq!(
            applied.as_ref().unwrap(),
            &PinOutcome::Kept(NAMED_ELSEWHERE)
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);
        assert_eq!(pin_result(Ok(INTEL), &applied), Err(NAMED_ELSEWHERE));
        assert_eq!(
            apply_pin(&path, &record, false, None).unwrap(),
            PinOutcome::Unchanged
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);
        // Setup installed this driver: the main screen's card wins.
        assert_eq!(
            apply_pin(&path, &record, true, Some(INTEL)).unwrap(),
            PinOutcome::Named
        );
        assert_eq!(named().as_deref(), Some(INTEL));
        assert_eq!(
            pin_result(Ok(INTEL), &Ok(PinOutcome::Named)),
            Ok(INTEL.to_string())
        );

        // A missing file stays missing.
        std::fs::remove_file(&path).unwrap();
        let applied = apply_pin(&path, &record, true, Some(INTEL));
        assert!(applied.is_err() && !path.exists());
        assert_eq!(
            pin_result(Ok(INTEL), &applied),
            Err("the settings file was left as it is")
        );
        assert_eq!(
            pin_result(
                Err("no adapter drives the main screen"),
                &Ok(PinOutcome::Unchanged)
            ),
            Err("no adapter drives the main screen")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Match the iPad's resolution rewrites the whole file, under the same
    /// rule: on a driver Setup did not install, a card the user or another
    /// app named stays named.
    #[test]
    fn a_whole_file_rewrite_keeps_a_card_someone_else_named() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-rewrite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        let named = || named_gpu(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let modes = default_modes();
        const INTEL: &str = "Intel(R) HD Graphics 630";
        const OTHER: &str = "NVIDIA GeForce GTX 1050";

        // No file yet: this host names the card and records it.
        assert_eq!(
            write_with_pin(&path, &record, false, &modes, Some(INTEL)).unwrap(),
            PinOutcome::Named
        );
        assert_eq!(named().as_deref(), Some(INTEL));
        assert_eq!(std::fs::read_to_string(&record).unwrap(), INTEL);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("<width>1920</width>"));
        // No card to name later: its own name goes, and so does the record.
        assert_eq!(
            write_with_pin(&path, &record, false, &modes, None).unwrap(),
            PinOutcome::Reset
        );
        assert_eq!(named(), None);
        assert!(!record.exists());

        // Someone else's card stays, with or without a card to name.
        std::fs::write(&path, VENDOR.replace("default", OTHER)).unwrap();
        let written = write_with_pin(&path, &record, false, &modes, Some(INTEL));
        assert_eq!(
            written.as_ref().unwrap(),
            &PinOutcome::Kept(NAMED_ELSEWHERE)
        );
        assert_eq!(named().as_deref(), Some(OTHER));
        assert_eq!(pin_result(Ok(INTEL), &written), Err(NAMED_ELSEWHERE));
        assert_eq!(
            write_with_pin(&path, &record, false, &modes, None).unwrap(),
            PinOutcome::Unchanged
        );
        assert_eq!(named().as_deref(), Some(OTHER));
        assert!(!record.exists());
        // On a driver Setup installed, the main screen's card wins.
        assert_eq!(
            write_with_pin(&path, &record, true, &modes, Some(INTEL)).unwrap(),
            PinOutcome::Named
        );
        assert_eq!(named().as_deref(), Some(INTEL));

        // A file that does not read as expected is replaced, naming the
        // card, only on a driver Setup installed.
        std::fs::write(&path, "<other/>").unwrap();
        assert_eq!(
            write_with_pin(&path, &record, true, &modes, Some(INTEL)).unwrap(),
            PinOutcome::Named
        );
        assert_eq!(named().as_deref(), Some(INTEL));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review round 3, defect 2: a card named in a way this host does not
    /// read (here CDATA, which the driver reads) counted as no card, and
    /// Match the iPad's resolution replaced it on a driver another app
    /// installed.
    #[test]
    fn a_whole_file_rewrite_keeps_a_file_it_cannot_read() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        let modes = default_modes();
        const INTEL: &str = "Intel(R) HD Graphics 630";
        let cdata = VENDOR.replace(">default<", "><![CDATA[NVIDIA GeForce GTX 1050]]><");
        for document in [cdata.as_str(), "<other/>"] {
            for wanted in [Some(INTEL), None] {
                std::fs::write(&path, document).unwrap();
                let written = write_with_pin(&path, &record, false, &modes, wanted);
                assert!(written.is_err(), "{document:?} {wanted:?}");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), document);
                assert_eq!(
                    pin_result(Ok(INTEL), &written),
                    Err("the settings file was left as it is")
                );
                assert!(!record.exists());
            }
            // Nor is it replaced without a card to name on a driver Setup
            // installed: the name in it may not be this host's.
            let written = write_with_pin(&path, &record, true, &modes, None);
            assert!(written.is_err(), "{document:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), document);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review round 3, defect 4: the record named the new card before the
    /// file was replaced. When the replacement failed, the file still held
    /// this host's earlier name, which the record no longer did, so every
    /// later attempt refused to replace it.
    #[test]
    fn a_failed_write_keeps_this_hosts_earlier_name_its_own() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        let named = || named_gpu(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // A directory where the new file is written first makes it fail.
        let blocker = path.with_extension("xml.tmp");
        let modes = default_modes();
        const INTEL: &str = "Intel(R) HD Graphics 630";
        const AMD: &str = "AMD Radeon(TM) Graphics";
        type Pin<'a> = dyn Fn(Option<&str>) -> io::Result<PinOutcome> + 'a;
        let edit: &Pin = &|wanted| apply_pin(&path, &record, false, wanted);
        let rewrite: &Pin = &|wanted| write_with_pin(&path, &record, false, &modes, wanted);
        for pin in [edit, rewrite] {
            std::fs::write(&path, VENDOR).unwrap();
            assert_eq!(pin(Some(INTEL)).unwrap(), PinOutcome::Named);
            for wanted in [Some(AMD), None] {
                std::fs::create_dir(&blocker).unwrap();
                assert!(pin(wanted).is_err(), "{wanted:?}");
                std::fs::remove_dir(&blocker).unwrap();
                assert_eq!(named().as_deref(), Some(INTEL));
                assert_eq!(std::fs::read_to_string(&record).unwrap(), INTEL);
            }
            // The next attempt replaces it.
            assert_eq!(pin(Some(AMD)).unwrap(), PinOutcome::Named);
            assert_eq!(named().as_deref(), Some(AMD));
            assert_eq!(std::fs::read_to_string(&record).unwrap(), AMD);
            assert_eq!(pin(None).unwrap(), PinOutcome::Reset);
            assert_eq!(named(), None);
            assert!(!record.exists());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Run a pin that a crash or power cut stops just before the settings
    /// file is replaced: what stays on disk is the record as it stood then,
    /// and the old file.
    fn crash_before_replace(record: &Path, new: Option<&str>) {
        let ours = recorded_pins(record);
        let ours: Vec<&str> = ours.iter().map(String::as_str).collect();
        let mut on_disk = None;
        record_around(record, new, &ours, || {
            on_disk = Some(std::fs::read_to_string(record).ok());
            Ok(())
        })
        .unwrap();
        let _ = std::fs::remove_file(record);
        if let Some(names) = on_disk.unwrap() {
            std::fs::write(record, names).unwrap();
        }
    }

    /// Review P3-1: the record named the new card before the settings file
    /// held it, so a crash or power cut between the two left this host's own
    /// name looking like another app's, and later attempts kept it.
    #[test]
    fn a_crash_before_a_new_name_is_written_keeps_the_old_one_this_hosts() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        let named = || named_gpu(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let modes = default_modes();
        const INTEL: &str = "Intel(R) HD Graphics 630";
        const AMD: &str = "AMD Radeon(TM) Graphics";
        type Pin<'a> = dyn Fn(Option<&str>) -> io::Result<PinOutcome> + 'a;
        let edit: &Pin = &|wanted| apply_pin(&path, &record, false, wanted);
        let rewrite: &Pin = &|wanted| write_with_pin(&path, &record, false, &modes, wanted);
        for pin in [edit, rewrite] {
            std::fs::write(&path, VENDOR).unwrap();
            assert_eq!(pin(Some(INTEL)).unwrap(), PinOutcome::Named);
            crash_before_replace(&record, Some(AMD));
            assert_eq!(named().as_deref(), Some(INTEL));
            // The next run still knows the name the file holds as its own.
            assert_eq!(pin(Some(AMD)).unwrap(), PinOutcome::Named);
            assert_eq!(named().as_deref(), Some(AMD));
            // Once the file is replaced, the record holds only the new name.
            assert_eq!(std::fs::read_to_string(&record).unwrap(), AMD);
            crash_before_replace(&record, Some(INTEL));
            assert_eq!(pin(None).unwrap(), PinOutcome::Reset);
            assert_eq!(named(), None);
            assert!(!record.exists());
        }
        // Neither file is left half written beside the real one.
        assert!(!record.with_extension("txt.tmp").exists());
        assert!(!path.with_extension("xml.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review P3-1: taking the name back deleted the record before the
    /// settings file was replaced, so a crash or power cut between the two
    /// left the file naming a card this host no longer knew it wrote.
    #[test]
    fn a_crash_before_the_name_is_taken_back_keeps_it_this_hosts() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-reset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        let named = || named_gpu(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let modes = default_modes();
        const INTEL: &str = "Intel(R) HD Graphics 630";
        const AMD: &str = "AMD Radeon(TM) Graphics";
        type Pin<'a> = dyn Fn(Option<&str>) -> io::Result<PinOutcome> + 'a;
        let edit: &Pin = &|wanted| apply_pin(&path, &record, false, wanted);
        let rewrite: &Pin = &|wanted| write_with_pin(&path, &record, false, &modes, wanted);
        for pin in [edit, rewrite] {
            std::fs::write(&path, VENDOR).unwrap();
            assert_eq!(pin(Some(INTEL)).unwrap(), PinOutcome::Named);
            crash_before_replace(&record, None);
            assert_eq!(named().as_deref(), Some(INTEL));
            // Still this host's: taken back on the next run.
            assert_eq!(pin(None).unwrap(), PinOutcome::Reset);
            assert_eq!(named(), None);
            assert!(!record.exists());
            // And replaced by another card.
            assert_eq!(pin(Some(INTEL)).unwrap(), PinOutcome::Named);
            crash_before_replace(&record, None);
            assert_eq!(pin(Some(AMD)).unwrap(), PinOutcome::Named);
            assert_eq!(named().as_deref(), Some(AMD));
            assert_eq!(pin(None).unwrap(), PinOutcome::Reset);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review round 3, defect 3: the marker counted whatever it said, after
    /// another app replaced or upgraded the driver.
    #[test]
    fn only_setups_marker_for_the_registered_driver_makes_it_this_hosts() {
        let dir = std::env::temp_dir().join(format!("vdd-owned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("driver")).unwrap();
        assert!(!driver_owned(&dir));
        // A marker for no driver registered here.
        std::fs::write(
            dir.join("driver").join("installed-by-eternalmonitor.txt"),
            "C:\\Elsewhere\\unins000.exe\r\n0.0.0",
        )
        .unwrap();
        assert!(!driver_owned(&dir));
        std::fs::remove_dir_all(&dir).unwrap();

        // The driver package Setup installed itself registers nothing.
        let own = dir.join("driver");
        std::fs::create_dir_all(&own).unwrap();
        let own = own.join("installed-by-eternalmonitor.txt");
        std::fs::write(&own, "EternalMonitor").unwrap();
        #[cfg(not(windows))] // Nothing is registered here; a Windows PC may differ.
        assert!(driver_owned(&dir));
        assert!(!marker_matches("EternalMonitor", r"C:\VDD", "25.05.03"));
        std::fs::remove_dir_all(&dir).unwrap();

        // What Setup up to 0.3.8 wrote, for the install the scripts find.
        const LOCATION: &str = "C:\\VirtualDisplayDriver";
        let setup = "C:\\VirtualDisplayDriver\\unins000.exe\r\n25.5.2";
        assert!(marker_matches(setup, LOCATION, "25.5.2"));
        assert!(marker_matches(
            setup,
            "C:\\VirtualDisplayDriver\\",
            "25.5.2"
        ));
        assert!(marker_matches(&setup.to_uppercase(), LOCATION, "25.5.2"));
        // Upgraded, or installed again elsewhere, by another app.
        assert!(!marker_matches(setup, LOCATION, "25.7.23"));
        assert!(!marker_matches(setup, "D:\\Tools\\VDD", "25.5.2"));
        assert!(!marker_matches("x", LOCATION, "25.5.2"));
        assert!(!marker_matches(&format!("{setup}\r\n"), LOCATION, "25.5.2"));
    }

    #[test]
    fn the_card_goes_inside_a_compact_root() {
        // Sol's case: no newline inside the root, one after it.
        let compact = "<vdd_settings><monitors><count>1</count></monitors></vdd_settings>\n";
        assert_eq!(
            with_gpu(compact, "X").as_deref(),
            Some("<vdd_settings>\n    <gpu>\n        <friendlyname>X</friendlyname>\n    </gpu><monitors><count>1</count></monitors></vdd_settings>\n")
        );
    }

    #[test]
    fn a_gpu_element_without_a_name_gets_one() {
        assert_eq!(
            with_gpu("<vdd_settings>\n    <gpu>\n    </gpu>\n</vdd_settings>\n", "X").as_deref(),
            Some("<vdd_settings>\n    <gpu>\n        <friendlyname>X</friendlyname>\n    </gpu>\n</vdd_settings>\n")
        );
        assert_eq!(
            with_gpu("<vdd_settings><gpu/></vdd_settings>", "X").as_deref(),
            Some("<vdd_settings><gpu><friendlyname>X</friendlyname></gpu></vdd_settings>")
        );
        assert_eq!(
            with_gpu(
                "<vdd_settings><gpu><friendlyname/></gpu></vdd_settings>",
                "X"
            )
            .as_deref(),
            Some("<vdd_settings><gpu><friendlyname>X</friendlyname></gpu></vdd_settings>")
        );
    }

    #[test]
    fn comments_line_endings_and_bom_are_kept() {
        let commented = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- e.g. <friendlyname>NVIDIA</friendlyname> -->\n<vdd_settings>\n    <gpu>\n        <friendlyname>A&amp;B</friendlyname> <!-- the card -->\n    </gpu>\n</vdd_settings>\n";
        assert_eq!(
            with_gpu(commented, "Intel(R) Iris(R) Xe Graphics"),
            Some(commented.replace(">A&amp;B<", ">Intel(R) Iris(R) Xe Graphics<"))
        );
        let crlf = "<vdd_settings>\r\n\t<monitors>\r\n\t</monitors>\r\n</vdd_settings>\r\n";
        assert_eq!(
            with_gpu(crlf, "X").as_deref(),
            Some("<vdd_settings>\r\n    <gpu>\r\n        <friendlyname>X</friendlyname>\r\n    </gpu>\r\n\t<monitors>\r\n\t</monitors>\r\n</vdd_settings>\r\n")
        );
        let bom = format!("\u{feff}{VENDOR}");
        assert_eq!(with_gpu(&bom, "X"), Some(bom.replace(">default<", ">X<")));
    }

    #[test]
    fn a_file_that_does_not_parse_as_expected_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-refuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vdd_settings.xml");
        for document in [
            "<vdd_settings><monitors></vdd_settings>",
            "<vdd_settings><count>1</count>",
            "<vdd_settings></vdd_settings>\n<gpu><friendlyname>x</friendlyname></gpu>\n",
            "<vdd_settings></vdd_settings>junk",
            "<vdd_settings><friendlyname>x</friendlyname></vdd_settings>",
            "<vdd_settings><gpu><friendlyname>a</friendlyname></gpu><gpu><friendlyname>b</friendlyname></gpu></vdd_settings>",
            "<vdd_settings><gpu><friendlyname>a<b/></friendlyname></gpu></vdd_settings>",
            "<other><gpu><friendlyname>a</friendlyname></gpu></other>",
            "",
        ] {
            assert_eq!(with_gpu(document, "X"), None, "{document}");
            std::fs::write(&path, document).unwrap();
            assert!(pin_gpu_in(&path, "X").is_err(), "{document}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), document, "changed: {document}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn documents_expat_rejects_are_left_alone() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-strict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vdd_settings.xml");
        let name = "<gpu><friendlyname>default</friendlyname></gpu>";
        for document in [
            // Sol's four: each was rewritten, and Expat rejected the result.
            format!("<vdd_settings version=2>{name}</vdd_settings>\n"),
            format!("<vdd_settings a=\"1\" a=\"2\">{name}</vdd_settings>\n"),
            format!("<vdd_settings>{name}</vdd_settings>\n<!DOCTYPE vdd_settings>\n"),
            format!("<vdd_settings>{name}<count>\u{1}</count></vdd_settings>\n"),
            // More of the same kind.
            format!("<vdd_settings>\n<?xml version=\"1.0\"?>{name}</vdd_settings>"),
            format!("<!DOCTYPE a><!DOCTYPE b><vdd_settings>{name}</vdd_settings>"),
            format!("<vdd_settings>{name}<count>&nbsp;</count></vdd_settings>"),
            format!("<vdd_settings>{name}<count>&#1;</count></vdd_settings>"),
            format!("<vdd_settings x=\"&bogus;\">{name}</vdd_settings>"),
            format!("<vdd_settings>{name}<!-- a -- b --></vdd_settings>"),
            format!("<vdd_settings>{name}<count>]]></count></vdd_settings>"),
            format!("<vdd_settings>{name}<1count/></vdd_settings>"),
        ] {
            assert_eq!(with_gpu(&document, "X"), None, "{document:?}");
            std::fs::write(&path, &document).unwrap();
            assert!(pin_gpu_in(&path, "X").is_err(), "{document:?}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                document,
                "changed: {document:?}"
            );
        }
        // A name that is not valid XML is not written either.
        let vendor = with_gpu(VENDOR, "Bad\u{1}Card");
        assert_eq!(vendor, None);
        // References XML defines are fine.
        let fine = format!("<?xml version=\"1.0\"?>\n<vdd_settings>{name}<count>&#65;&lt;</count></vdd_settings>\n");
        assert_eq!(with_gpu(&fine, "X"), Some(fine.replace(">default<", ">X<")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The driver's own vdd_settings.xml from Virtual-Display-Driver 25.5.2
    /// (MIT), byte for byte: single-quoted declaration, many comments.
    const VENDOR_FILE: &str = include_str!("../tests/fixtures/vdd_settings-25.5.2.xml");

    /// The same from 26.12.3, which Setup puts on a new PC.
    const VENDOR_FILE_26: &str = include_str!("../tests/fixtures/vdd_settings-26.12.3.xml");

    #[test]
    fn the_26_12_3_defaults_are_read_and_only_their_card_changes() {
        assert_eq!(named_gpu(VENDOR_FILE_26), Ok(None));
        assert_eq!(cursor_set_by(VENDOR_FILE_26), hardware(128, 128));
        assert_eq!(
            with_gpu(VENDOR_FILE_26, "Intel(R) Iris(R) Xe Graphics"),
            Some(VENDOR_FILE_26.replace(
                "<friendlyname>default</friendlyname>",
                "<friendlyname>Intel(R) Iris(R) Xe Graphics</friendlyname>"
            ))
        );
        // It asks for Direct3D 12; this host's own file doesn't.
        assert!(VENDOR_FILE_26.contains("<D3D12SwapChain>true</D3D12SwapChain>"));
        assert!(render(&default_modes(), None).contains("<D3D12SwapChain>false</D3D12SwapChain>"));
    }

    #[test]
    fn only_the_shapes_this_host_and_the_driver_write_are_edited() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-allow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vdd_settings.xml");
        let name = "<gpu><friendlyname>default</friendlyname></gpu>";
        for document in [
            // Sol's four: each was rewritten.
            format!("<vdd_settings a=\"<\">{name}</vdd_settings>\n"),
            format!("<?xml?>\n<vdd_settings>{name}</vdd_settings>\n"),
            format!("<!DOCTYPE vdd_settings [<!ENTITY>]>\n<vdd_settings>{name}</vdd_settings>\n"),
            format!("<?1pi data?>\n<vdd_settings>{name}</vdd_settings>\n"),
            // Everything outside the allow-list.
            format!(
                "<vdd_settings>\n<gpu enabled=\"yes\">{}</gpu></vdd_settings>",
                "<friendlyname>default</friendlyname>"
            ),
            format!("<!DOCTYPE vdd_settings>\n<vdd_settings>{name}</vdd_settings>"),
            format!("<?xml-stylesheet href=\"a.css\"?>\n<vdd_settings>{name}</vdd_settings>"),
            format!("<vdd_settings>{name}<?pi x?></vdd_settings>"),
            format!("<vdd_settings>{name}<count><![CDATA[1]]></count></vdd_settings>"),
            format!("<?xml version=\"1.1\"?>\n<vdd_settings>{name}</vdd_settings>"),
            format!(
                "<?xml version=\"1.0\" encoding=\"latin1\"?>\n<vdd_settings>{name}</vdd_settings>"
            ),
            format!(
                "<?xml version=\"1.0\"  encoding=\"utf-8\"?>\n<vdd_settings>{name}</vdd_settings>"
            ),
            format!("<?xml version=\"1.0' ?>\n<vdd_settings>{name}</vdd_settings>"),
            format!(" <?xml version=\"1.0\"?>\n<vdd_settings>{name}</vdd_settings>"),
        ] {
            assert_eq!(with_gpu(&document, "X"), None, "{document:?}");
            std::fs::write(&path, &document).unwrap();
            assert!(pin_gpu_in(&path, "X").is_err(), "{document:?}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                document,
                "changed: {document:?}"
            );
        }
        // Every declaration shape the allow-list names, and none.
        for declaration in [
            "",
            "<?xml version=\"1.0\"?>\n",
            "<?xml version='1.0' encoding='utf-8'?>\n",
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
            "<?xml version=\"1.0\" standalone='no'?>\n",
        ] {
            let document = format!("{declaration}<vdd_settings>{name}</vdd_settings>\n");
            assert_eq!(
                with_gpu(&document, "X"),
                Some(document.replace(">default<", ">X<")),
                "{document:?}"
            );
        }
        // The driver's own file is edited in place, and so is this host's.
        assert_eq!(
            with_gpu(VENDOR_FILE, "Intel(R) Iris(R) Xe Graphics"),
            Some(VENDOR_FILE.replace(
                "<friendlyname>default</friendlyname>",
                "<friendlyname>Intel(R) Iris(R) Xe Graphics</friendlyname>"
            ))
        );
        std::fs::write(&path, VENDOR_FILE).unwrap();
        assert!(pin_gpu_in(&path, "X").unwrap());
        let ours = render(&modes_for_client(1668, 2420, 120), Some("A"));
        assert_eq!(with_gpu(&ours, "B"), Some(ours.replace(">A<", ">B<")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_pin_is_corrected_and_a_current_one_left_alone() {
        let dir = std::env::temp_dir().join(format!("vdd-pin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vdd_settings.xml");
        // Pinned earlier to a card that no longer drives the main screen.
        let stale = with_gpu(VENDOR, "AMD Radeon(TM) Graphics").unwrap();
        std::fs::write(&path, &stale).unwrap();
        assert!(pin_gpu_in(&path, "NVIDIA GeForce RTX 5080").unwrap());
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            written,
            with_gpu(VENDOR, "NVIDIA GeForce RTX 5080").unwrap()
        );
        assert!(
            !pin_gpu_in(&path, "NVIDIA GeForce RTX 5080").unwrap(),
            "no rewrite"
        );
        // No file: none is made, so the driver keeps its built-in modes.
        let missing = dir.join("missing.xml");
        assert!(pin_gpu_in(&missing, "NVIDIA GeForce RTX 5080").is_err());
        assert!(!missing.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_is_atomic_and_creates_the_directory() {
        let dir = std::env::temp_dir().join(format!("vdd-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("vdd_settings.xml");
        write_to(&path, &modes_for_client(1668, 2420, 120), None).expect("write settings");
        let written = std::fs::read_to_string(&path).expect("read back");
        assert!(written.contains("<width>2420</width>"));
        assert!(!path.with_extension("xml.tmp").exists(), "tmp cleaned up");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `text` as UTF-16, little or big endian, with or without a byte order
    /// mark.
    fn utf16(text: &str, big_endian: bool, bom: bool) -> Vec<u8> {
        let units = bom.then_some(0xFEFF).into_iter().chain(text.encode_utf16());
        units
            .flat_map(|unit| {
                if big_endian {
                    unit.to_be_bytes()
                } else {
                    unit.to_le_bytes()
                }
            })
            .collect()
    }

    /// Field triage round 2: a settings file saved as UTF-16 was "not valid
    /// UTF-8", so the second screen kept the driver's old modes and the card
    /// was never named.
    #[test]
    fn a_utf16_or_bom_settings_file_is_read_and_written_back_as_utf8() {
        let dir = std::env::temp_dir().join(format!("vdd-encoding-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        const INTEL: &str = "Intel(R) HD Graphics 630";
        let declared16 = VENDOR.replace("encoding='utf-8'", "encoding='UTF-16'");
        let fixtures: Vec<(&str, Vec<u8>)> = vec![
            ("utf-16 le, bom", utf16(&declared16, false, true)),
            ("utf-16 be, bom", utf16(&declared16, true, true)),
            ("utf-16 le, no bom", utf16(&declared16, false, false)),
            ("utf-16 be, no bom", utf16(&declared16, true, false)),
            ("utf-16 le, bom, utf-8 declared", utf16(VENDOR, false, true)),
            (
                "utf-8, bom",
                [&[0xEF, 0xBB, 0xBF][..], VENDOR.as_bytes()].concat(),
            ),
        ];
        for (name, bytes) in &fixtures {
            // Only the card changes, as the driver will read it.
            std::fs::write(&path, bytes).unwrap();
            let _ = std::fs::remove_file(&record);
            let pinned = apply_pin(&path, &record, false, Some(INTEL));
            assert_eq!(pinned.ok(), Some(PinOutcome::Named), "{name}");
            let written = std::fs::read(&path).unwrap();
            let text = String::from_utf8(written.clone()).expect(name);
            let body = text.strip_prefix('\u{feff}').unwrap_or(&text);
            assert!(
                body.starts_with("<?xml version='1.0' encoding='utf-8'?>\r\n"),
                "{name}: {body:?}"
            );
            assert_eq!(named_gpu(&text), Ok(Some(INTEL.to_string())), "{name}");
            assert_eq!(
                text.starts_with('\u{feff}'),
                name.starts_with("utf-8"),
                "{name}"
            );
            assert_eq!(
                body,
                VENDOR.replace(">default<", &format!(">{INTEL}<")),
                "{name}"
            );

            // Match the iPad's resolution writes the whole file, as UTF-8.
            std::fs::write(&path, bytes).unwrap();
            let _ = std::fs::remove_file(&record);
            let modes = modes_for_client(1640, 2360, 60);
            let written = write_with_pin(&path, &record, false, &modes, Some(INTEL));
            assert_eq!(written.ok(), Some(PinOutcome::Named), "{name}");
            let text = std::fs::read_to_string(&path).expect(name);
            assert_eq!(text, render(&modes, Some(INTEL)), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review r1: UTF-32's little-endian byte order mark starts like
    /// UTF-16's. Read as UTF-16 it held NULs, did not parse, and a driver
    /// Setup installed with a card to name had the whole file replaced.
    #[test]
    fn a_utf32_settings_file_is_left_byte_for_byte() {
        let dir = std::env::temp_dir().join(format!("vdd-encoding-32-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        const INTEL: &str = "Intel(R) HD Graphics 630";
        let utf32 = |big_endian: bool, bom: bool| -> Vec<u8> {
            bom.then_some('\u{feff}')
                .into_iter()
                .chain(VENDOR.chars())
                .flat_map(|c| {
                    let c = c as u32;
                    if big_endian {
                        c.to_be_bytes()
                    } else {
                        c.to_le_bytes()
                    }
                })
                .collect()
        };
        for (name, bytes) in [
            ("utf-32 le, bom", utf32(false, true)),
            ("utf-32 be, bom", utf32(true, true)),
            ("utf-32 le, no bom", utf32(false, false)),
            ("utf-32 be, no bom", utf32(true, false)),
        ] {
            for owned in [false, true] {
                std::fs::write(&path, &bytes).unwrap();
                let written = write_with_pin(&path, &record, owned, &default_modes(), Some(INTEL));
                assert!(written.is_err(), "{name} owned={owned}");
                assert!(
                    apply_pin(&path, &record, owned, Some(INTEL)).is_err(),
                    "{name}"
                );
                assert!(pin_gpu_in(&path, INTEL).is_err(), "{name}");
                assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name} owned={owned}");
                assert!(!record.exists(), "{name} owned={owned}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file in another encoding, or broken UTF-16, may hold anything:
    /// it stays byte for byte, and the error says why.
    #[test]
    fn a_settings_file_in_another_encoding_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("vdd-encoding-other-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        // Not UTF-8, in an encoding this host does not know.
        let unknown = stray_byte(&VENDOR.replace("encoding='utf-8'", "encoding='x-unknown'"));
        // UTF-8 with a stray byte: after a byte order mark, or with UTF-8
        // beyond ASCII after it (the vendor file's comments) or before it.
        let bom = [&[0xEF, 0xBB, 0xBF][..], &stray_byte(VENDOR)].concat();
        // A double-byte system code page may read these as its own text, so
        // they are refused only in a single-byte one (and off Windows, where
        // no code page is read); utf8_with_a_stray_byte_is_not_read_in_a_
        // single_byte_code_page tests both in 1252 on any system.
        let mixed = if cfg!(not(windows)) || single_byte(ANSI) {
            vec![
                ("utf-8 after a stray byte", mixed_after()),
                ("utf-8 before a stray byte", mixed_before()),
            ]
        } else {
            eprintln!("skipped the mixed UTF-8 cases: the system's code page is not single-byte");
            Vec::new()
        };
        // A double-byte character cut short.
        let mut broken = declared(CP949, "euc-kr");
        let at = broken.iter().position(|&b| b >= 0x80).unwrap();
        broken[at + 1] = b' ';
        let mut odd = utf16(VENDOR, false, true);
        odd.push(b' ');
        let mut lone = utf16(VENDOR, false, true);
        lone.extend_from_slice(&0xD800u16.to_le_bytes());
        // Off Windows no code page is read; on it, the system's code page
        // reads this (a_file_in_the_systems_code_page_is_written_back_as_utf8).
        let ansi = cfg!(not(windows)).then(|| ("ansi", stray_byte(VENDOR)));
        for (name, bytes) in [
            ("unknown encoding", unknown),
            ("utf-8 bom, stray byte", bom),
            ("broken code page", broken),
            ("odd utf-16", odd),
            ("lone surrogate", lone),
        ]
        .into_iter()
        .chain(mixed)
        .chain(ansi)
        {
            std::fs::write(&path, &bytes).unwrap();
            let pinned = apply_pin(&path, &record, false, Some("Intel(R) HD Graphics 630"));
            let error = pinned.expect_err(name);
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}");
            assert_eq!(
                error.to_string(),
                "the settings file is in no encoding this host reads"
            );
            for owned in [false, true] {
                let written = write_with_pin(&path, &record, owned, &default_modes(), Some("x"));
                assert!(written.is_err(), "{name}");
            }
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
            assert_eq!(backups(&dir), Vec::<Vec<u8>>::new(), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `text` naming the card `Radeon` followed by the byte 0xAE, which is
    /// `®` in code page 1252 and not UTF-8.
    fn stray_byte(text: &str) -> Vec<u8> {
        let mut bytes = text.replace(">default<", ">Radeon<").into_bytes();
        let at = bytes.windows(7).position(|w| w == b"Radeon<").unwrap() + 6;
        bytes.insert(at, 0xAE);
        bytes
    }

    /// UTF-8 beyond ASCII after a stray byte: the vendor file's comments.
    fn mixed_after() -> Vec<u8> {
        stray_byte(VENDOR_FILE)
    }

    /// UTF-8 beyond ASCII before a stray byte.
    fn mixed_before() -> Vec<u8> {
        stray_byte(&VENDOR.replace("<vdd_settings>", "<vdd_settings><!-- \u{E9} -->"))
    }

    /// The driver's file saved in code page 949 as Notepad's ANSI does: its
    /// `encoding='utf-8'` declaration stays. A comment holds a folder path in
    /// non-ASCII text, and so does the card's name.
    const CP949: &[u8] = include_bytes!("../tests/fixtures/vdd_settings-25.5.2-cp949.xml");
    const VENDOR_DECLARATION: &str = "<?xml version='1.0' encoding='utf-8'?>\r\n";

    /// The code page 949 fixture and its code page 936 twin, each with its
    /// code page, the text it holds, and the card it names.
    #[cfg(windows)]
    fn code_page_fixtures() -> [(&'static [u8], u32, String, &'static str); 2] {
        let text = |comment: &str, card: &str| {
            VENDOR_FILE
                .replacen(
                    "<vdd_settings>\r\n",
                    &format!("<vdd_settings>\r\n    <!-- {comment} -->\r\n"),
                    1,
                )
                .replace(">default<", &format!(">{card}<"))
        };
        const CP949_CARD: &str = "Microsoft 기본 렌더링 드라이버";
        const CP936_CARD: &str = "Microsoft 基本呈现驱动程序";
        [
            (
                CP949,
                949,
                text("가상 디스플레이 설정: D:\\도구\\디스플레이", CP949_CARD),
                CP949_CARD,
            ),
            (
                include_bytes!("../tests/fixtures/vdd_settings-25.5.2-cp936.xml"),
                936,
                text("虚拟显示器设置: D:\\工具\\显示器", CP936_CARD),
                CP936_CARD,
            ),
        ]
    }

    /// A code page fixture declaring `label` as its encoding instead.
    fn declared(fixture: &[u8], label: &str) -> Vec<u8> {
        let body = fixture.strip_prefix(VENDOR_DECLARATION.as_bytes()).unwrap();
        let declaration = format!("<?xml version=\"1.0\" encoding=\"{label}\"?>\r\n");
        [declaration.as_bytes(), body].concat()
    }

    /// The backups beside the settings file in `dir`.
    fn backups(dir: &Path) -> Vec<Vec<u8>> {
        let mut found: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with("vdd_settings.xml.bak-")
            })
            .collect();
        found.sort();
        found
            .iter()
            .map(|path| std::fs::read(path).unwrap())
            .collect()
    }

    /// Field triage round 3: a settings file saved in a Windows code page
    /// was "not valid UTF-8", so the second screen kept the driver's old
    /// modes and the card was never named. Declared UTF-8 as Notepad leaves
    /// it, or not declared, it is in the system's code page, given here.
    #[cfg(windows)]
    #[test]
    fn a_code_page_settings_file_is_read_in_the_systems_code_page() {
        const INTEL: &str = "Intel(R) HD Graphics 630";
        for (bytes, code_page, text, card) in code_page_fixtures() {
            let undeclared = bytes.strip_prefix(VENDOR_DECLARATION.as_bytes()).unwrap();
            let body = text.strip_prefix(VENDOR_DECLARATION).unwrap();
            for (bytes, text) in [(bytes, text.as_str()), (undeclared, body)] {
                assert_eq!(
                    decode_settings(bytes, code_page),
                    Some((text.to_string(), true)),
                    "{code_page}"
                );
                assert_eq!(named_gpu(text), Ok(Some(card.to_string())));
                assert_eq!(with_gpu(text, INTEL), Some(text.replace(card, INTEL)));
            }
            // UTF-8 stays UTF-8 whatever the system's code page.
            assert_eq!(
                decode_settings(text.as_bytes(), code_page),
                Some((text.clone(), false))
            );
        }
    }

    /// A declaration may name the code page instead. Either way the file is
    /// written back as UTF-8, declared so, which the driver's reader takes to
    /// the end, and the file as it was is kept beside it.
    #[cfg(windows)]
    #[test]
    fn a_code_page_settings_file_is_written_back_as_utf8_with_a_backup() {
        let dir = std::env::temp_dir().join(format!("vdd-encoding-cp-{}", std::process::id()));
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        const INTEL: &str = "Intel(R) HD Graphics 630";
        const AMD: &str = "AMD Radeon(TM) Graphics";
        let modes = modes_for_client(1640, 2360, 60);
        let labels = [
            (
                949,
                &["euc-kr", "ks_c_5601-1987", "windows-949", "CP949"][..],
            ),
            (936, &["gb2312", "GBK", "windows-936", "cp936"][..]),
        ];
        for (bytes, code_page, text, card) in code_page_fixtures() {
            let utf8 = text.replacen(
                VENDOR_DECLARATION,
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n",
                1,
            );
            let (_, labels) = labels.iter().find(|(page, _)| *page == code_page).unwrap();
            for label in *labels {
                let declared = declared(bytes, label);
                let fresh = || {
                    let _ = std::fs::remove_dir_all(&dir);
                    std::fs::create_dir_all(&dir).unwrap();
                    std::fs::write(&path, &declared).unwrap();
                };

                // Only the card changes, as the driver will read it.
                fresh();
                let pinned = apply_pin(&path, &record, true, Some(INTEL));
                assert_eq!(pinned.ok(), Some(PinOutcome::Named), "{label}");
                let written = std::fs::read_to_string(&path).expect(label);
                assert_eq!(written, utf8.replace(card, INTEL), "{label}");
                assert_eq!(backups(&dir), vec![declared.clone()], "{label}");
                // The file is UTF-8 now: the next write keeps the backup.
                let pinned = apply_pin(&path, &record, true, Some(AMD));
                assert_eq!(pinned.ok(), Some(PinOutcome::Named), "{label}");
                assert_eq!(
                    std::fs::read_to_string(&path).unwrap(),
                    utf8.replace(card, AMD)
                );
                assert_eq!(backups(&dir), vec![declared.clone()], "{label}");

                // When the card stays, another app's or the driver's choice,
                // the file is still written as UTF-8, so the driver reads it
                // to the end.
                for (wanted, outcome) in [
                    (Some(INTEL), PinOutcome::Kept(NAMED_ELSEWHERE)),
                    (Some(card), PinOutcome::Unchanged),
                    (None, PinOutcome::Unchanged),
                ] {
                    fresh();
                    let pinned = apply_pin(&path, &record, false, wanted);
                    assert_eq!(pinned.ok(), Some(outcome), "{label} {wanted:?}");
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), utf8, "{label}");
                    assert_eq!(backups(&dir), vec![declared.clone()], "{label}");
                }
                fresh();
                assert_eq!(pin_gpu_in(&path, card).ok(), Some(true), "{label}");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), utf8, "{label}");
                assert_eq!(backups(&dir), vec![declared.clone()], "{label}");

                // Match the iPad's resolution writes the whole file, keeping
                // the card another app named.
                fresh();
                let written = write_with_pin(&path, &record, false, &modes, Some(INTEL));
                assert_eq!(
                    written.ok(),
                    Some(PinOutcome::Kept(NAMED_ELSEWHERE)),
                    "{label}"
                );
                let text = std::fs::read_to_string(&path).expect(label);
                assert_eq!(text, render(&modes, Some(card)), "{label}");
                assert_eq!(backups(&dir), vec![declared.clone()], "{label}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review r1: the system's code page, which reads a file declared UTF-8
    /// that is not or declaring nothing, had no test of its own. Here it is
    /// the driver's file saved as ANSI on a system whose code page is 1252,
    /// as on CI and the test PC, naming a card outside ASCII. Another code
    /// page reads these bytes as other characters, so the test needs 1252.
    #[cfg(windows)]
    #[test]
    fn a_file_in_the_systems_code_page_is_written_back_as_utf8() {
        let ansi_code_page = unsafe { windows::Win32::Globalization::GetACP() };
        if ansi_code_page != 1252 {
            eprintln!("skipped: the system's code page is {ansi_code_page}, not 1252");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vdd-encoding-acp-{}", std::process::id()));
        let (path, record) = (
            dir.join("vdd_settings.xml"),
            dir.join("app").join("vdd-pin.txt"),
        );
        const INTEL: &str = "Intel(R) HD Graphics 630";
        const CARD: &str = "Radeon\u{AE}";
        let text = VENDOR_FILE.replace(">default<", &format!(">{CARD}<"));
        // As Notepad saves it: `®` is 0xAE and the comments' `’` 0x92.
        let ansi: Vec<u8> = text
            .chars()
            .map(|c| match c {
                '\u{AE}' => 0xAE,
                '\u{2019}' => 0x92,
                c => u8::try_from(c).ok().filter(u8::is_ascii).unwrap(),
            })
            .collect();
        let fresh = || {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &ansi).unwrap();
        };
        assert_eq!(decode_settings(&ansi, ANSI), Some((text.clone(), true)));

        // The card another app named stays, or this one, or the driver's
        // choice; the file is written as UTF-8 all the same.
        for (owned, wanted, outcome, card) in [
            (false, Some(INTEL), PinOutcome::Kept(NAMED_ELSEWHERE), CARD),
            (false, Some(CARD), PinOutcome::Unchanged, CARD),
            (true, Some(INTEL), PinOutcome::Named, INTEL),
        ] {
            fresh();
            let pinned = apply_pin(&path, &record, owned, wanted);
            assert_eq!(pinned.ok(), Some(outcome), "{wanted:?}");
            let written = std::fs::read_to_string(&path).unwrap();
            assert_eq!(written, text.replace(CARD, card), "{wanted:?}");
            assert_eq!(backups(&dir), vec![ansi.clone()], "{wanted:?}");
        }

        // Match the iPad's resolution writes the whole file.
        fresh();
        let modes = modes_for_client(1640, 2360, 60);
        let written = write_with_pin(&path, &record, false, &modes, Some(INTEL));
        assert_eq!(written.ok(), Some(PinOutcome::Kept(NAMED_ELSEWHERE)));
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, render(&modes, Some(CARD)));
        assert_eq!(backups(&dir), vec![ansi.clone()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review r1: UTF-8 with a stray byte read in a single-byte code page
    /// garbles its UTF-8 text. A double-byte code page's text may hold
    /// what reads as UTF-8, so only single-byte code pages refuse it.
    #[cfg(windows)]
    #[test]
    fn utf8_with_a_stray_byte_is_not_read_in_a_single_byte_code_page() {
        let text = VENDOR.replace(">default<", ">Radeon\u{AE}<");
        assert_eq!(
            decode_settings(&stray_byte(VENDOR), 1252),
            Some((text, true))
        );
        let bom = [&[0xEF, 0xBB, 0xBF][..], &stray_byte(VENDOR)].concat();
        assert_eq!(decode_settings(&bom, 1252), None);
        assert_eq!(decode_settings(&mixed_after(), 1252), None);
        assert_eq!(decode_settings(&mixed_before(), 1252), None);
        assert!(single_byte(1252) && !single_byte(949) && !single_byte(936));
    }

    /// Review r1: a second conversion the same day kept no copy of the file
    /// it replaced.
    #[test]
    fn each_original_of_a_day_is_backed_up_once() {
        let dir = std::env::temp_dir().join(format!("vdd-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vdd_settings.xml");
        let date = "20261108";
        let mut names = Vec::new();
        for original in ["one", "two", "one", "three", "two"] {
            std::fs::write(&path, original).unwrap();
            names.push(back_up_dated(&path, date).unwrap());
        }
        let name = |suffix: &str| format!("vdd_settings.xml.bak-{date}{suffix}");
        assert_eq!(
            names,
            [name(""), name("-2"), name(""), name("-3"), name("-2")]
        );
        assert_eq!(
            backups(&dir),
            [b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn encoding_names_are_windows_code_pages() {
        for (label, expected) in [
            ("euc-kr", Some(949)),
            ("ks_c_5601-1987", Some(949)),
            ("windows-949", Some(949)),
            ("cp949", Some(949)),
            ("gb2312", Some(936)),
            ("gbk", Some(936)),
            ("x-windows-936", Some(936)),
            ("windows-1252", None),
            ("iso-8859-1", None),
            ("utf-16", None),
            ("x-unknown", None),
        ] {
            assert_eq!(code_page(label), expected, "{label}");
        }
        let at = |seconds| std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        assert_eq!(utc_date(at(0)), "19700101");
        assert_eq!(utc_date(at(951_868_800)), "20000301");
        assert_eq!(utc_date(at(1_709_251_199)), "20240229");
        assert_eq!(utc_date(at(1_794_096_000)), "20261108");
    }

    /// Windows 11 writes the bytes 0.3.6 wrote, and the swap chain block.
    /// The fixtures are the output of 0.3.6's `render`, built on its own from
    /// the release candidate before that change (base 7984d165), for these
    /// modes and cards.
    #[test]
    fn the_file_is_the_one_0_3_6_wrote_but_for_the_swap_chain() {
        let modes = [
            (2420, 1668, 120),
            (2420, 1668, 60),
            (1920, 1080, 60),
            (1600, 1200, 60),
        ]
        .map(|(width, height, refresh_hz)| VddMode {
            width,
            height,
            refresh_hz,
        });
        // A Windows checkout may turn the fixtures' line ends into CRLF.
        let fixture = |text: &str| {
            text.replace("\r\n", "\n")
                .replace(CURSOR, &format!("{SWAP_CHAIN}{CURSOR}"))
        };
        let none = fixture(include_str!(
            "../tests/fixtures/vdd_settings-0.3.6-render.xml"
        ));
        let gpu = fixture(include_str!(
            "../tests/fixtures/vdd_settings-0.3.6-render-gpu.xml"
        ));
        let card = "NVIDIA GeForce RTX 3060 & <Co>";
        assert_eq!(render(&modes, None), none);
        assert_eq!(render_with(&modes, None, false), none);
        assert_eq!(render(&modes, Some(card)), gpu);
        assert_eq!(render_with(&modes, Some(card), false), gpu);
    }

    /// Windows 10 only: the driver's own log is one `<options><logging>`
    /// block in the host's whole-file write, and everything else is byte for
    /// byte the file every other Windows gets. The next write without it
    /// drops it.
    #[test]
    fn the_driver_log_block_is_the_only_difference() {
        let modes = modes_for_client(1668, 2420, 120);
        for gpu in [None, Some("NVIDIA GeForce RTX 3060")] {
            let plain = render(&modes, gpu);
            assert!(!plain.contains("logging"));
            let logged = render_with(&modes, gpu, true);
            assert_eq!(logged.replace(DRIVER_LOG, ""), plain);
            assert!(logged.ends_with(&format!("{DRIVER_LOG}</vdd_settings>\n")));
            assert!(!logged.contains("debuglogging"), "the default level only");
            assert_eq!(named_gpu(&logged), named_gpu(&plain));
            assert_eq!(cursor_set_by(&logged), cursor_set_by(&plain));
        }
        let dir = temp_dir("vdd-settings-driver-log-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vdd_settings.xml");
        let record = dir.join("pins.txt");
        write_with_pin_logged(&path, &record, true, &modes, None, true).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            render_with(&modes, None, true)
        );
        write_with_pin(&path, &record, true, &modes, None).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            render(&modes, None)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_drivers_folder_follows_vddpath() {
        assert_eq!(
            driver_folder(&RegValue::Absent),
            Some(std::path::PathBuf::from(DRIVER_FOLDER))
        );
        assert_eq!(
            driver_folder(&RegValue::Present(r"D:\VDD".into())),
            Some(std::path::PathBuf::from(r"D:\VDD"))
        );
        assert_eq!(driver_folder(&RegValue::Present(" ".into())), None);
        assert_eq!(driver_folder(&RegValue::Failed), None);
    }

    /// iPhone Duo reports its panels portrait-native, like an iPad: inner
    /// 1878x2670 and outer 1398x2034, both at 120 Hz.
    #[test]
    fn iphone_duo_panels_get_even_landscape_modes_at_120_hz() {
        for (w, h) in [(1878, 2670), (1398, 2034)] {
            let modes = modes_for_client(w, h, 120);
            let native = VddMode {
                width: u32::from(h),
                height: u32::from(w),
                refresh_hz: 120,
            };
            assert_eq!(modes[0], native, "{w}x{h}");
            assert_eq!(
                modes[1],
                VddMode {
                    refresh_hz: 60,
                    ..native
                },
                "{w}x{h}"
            );
            for mode in &modes {
                assert!(mode.width >= mode.height, "{w}x{h}: {mode:?}");
                assert_eq!(mode.width % 2, 0, "{w}x{h}: {mode:?}");
                assert_eq!(mode.height % 2, 0, "{w}x{h}: {mode:?}");
            }
        }
    }
}
