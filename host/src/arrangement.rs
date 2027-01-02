//! Where the iPad stands on the desk: reads Windows' display arrangement for
//! the home page's picture, and moves the second screen to the side the user
//! puts the iPad on.
//!
//! Only the second screen ever moves. The PC's own screens, their sizes and
//! the primary display stay exactly as Windows has them, and nothing moves
//! until the user moves the iPad: from then on that iPad's side is
//! remembered, and applied when it connects again. One thing follows: where
//! Windows had put the second screen between two of the PC's, those stand
//! side by side again once it leaves, as Windows leaves no gap. And where
//! Windows made the second screen the primary display as it came on, the
//! PC's primary display gets the corner back ([`keep_primary`]), every
//! screen moved by the same amount, for now only.
//!
//! A move is checked by Windows, applied, and read back. Windows changes the
//! arrangement in one step and keeps it only once the read shows the screens
//! as they should be; otherwise the arrangement from before is put back. A
//! crash in between leaves nothing to undo: the arrangement isn't Windows'
//! saved one yet, and the next start turns the second screen off, which
//! leaves the PC's screens where they were.
//!
//! Every move runs on the thread that turns the second screen on and off
//! (`capture::second_screen`), so it never crosses the display guard's own
//! changes.
//!
//! On a Mac the same rules hold for macOS' arrangement, which is in points
//! instead of pixels. macOS can't say beforehand whether it would take an
//! arrangement, and it may push screens together that don't touch, so there
//! the read afterwards decides alone. The thread that makes the display
//! (`virtual_display::owner`) moves it.
//!
//! What stays afterwards on a Mac: the side, in this app's own
//! [`SIDE_RECORD`]. The arrangement itself is only set for the login session,
//! so nothing of it is written to macOS' settings. macOS keeps one for each
//! set of screens, so the one with only the Mac's own screens is never
//! touched and is back as soon as the second screen is gone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::vdd_settings::RecordSaver;

mod placement;
pub use placement::Placement;
pub(crate) use placement::{Layout as FineLayout, Position, SIDES as EDGES};

/// How long the home page says that a move or a change of size didn't work.
const FAILED_FOR: Duration = Duration::from_secs(10);

/// Counts the times this app changed Windows' arrangement.
#[cfg(windows)]
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Goes up when this app has moved a screen: capture then looks again where
/// the screen it shows stands, for touches to land there.
#[cfg(windows)]
pub(crate) fn changes() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

/// In the app data folder: the side each iPad was put on.
pub const SIDE_RECORD: &str = "ipad-sides.json";

/// The side of the PC's screens the iPad stands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Above,
    Below,
}

/// One screen of the desktop, in Windows' desktop pixels or macOS' points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    /// Windows' numbers for the monitor: its adapter and target. On a Mac
    /// 0 and its display ID.
    pub id: (u64, u32),
    /// The second screen on the iPad, else one of the PC's own.
    pub ipad: bool,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Screen {
    pub fn right(&self) -> i32 {
        self.left + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.top + self.height
    }

    /// Windows and macOS put the primary display's corner at the origin.
    pub fn primary(&self) -> bool {
        (self.left, self.top) == (0, 0)
    }
}

/// What Windows calls a monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorName {
    /// As [`Screen::id`].
    pub id: (u64, u32),
    /// The display it shows, as `\\.\DISPLAY1`: what a choice is saved as.
    pub device: String,
    /// What its maker calls it, or empty.
    pub name: String,
    /// The screen of a laptop.
    pub built_in: bool,
}

/// The smallest box around the PC's own screens: left, top, right, bottom.
pub fn bounds(screens: &[Screen]) -> Option<(i32, i32, i32, i32)> {
    screens
        .iter()
        .filter(|screen| !screen.ipad)
        .map(|s| (s.left, s.top, s.right(), s.bottom()))
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

/// The side of a box `width` by `height` that a point `dx`, `dy` from its
/// centre is nearest to.
pub fn nearest_side(dx: f32, dy: f32, width: f32, height: f32) -> Side {
    if dx.abs() * height > dy.abs() * width {
        if dx > 0.0 {
            Side::Right
        } else {
            Side::Left
        }
    } else if dy > 0.0 {
        Side::Below
    } else {
        Side::Above
    }
}

/// The side the iPad is on now. `None` without an iPad or a PC screen.
pub fn side_now(screens: &[Screen]) -> Option<Side> {
    let ipad = screens.iter().find(|screen| screen.ipad)?;
    let (left, top, right, bottom) = bounds(screens)?;
    Some(if ipad.left >= right {
        Side::Right
    } else if ipad.right() <= left {
        Side::Left
    } else if ipad.top >= bottom {
        Side::Below
    } else if ipad.bottom() <= top {
        Side::Above
    } else {
        // Beside one screen and within the box around all of them.
        let centre = |a: i32, b: i32| (a + b) as f32 / 2.0;
        nearest_side(
            centre(ipad.left, ipad.right()) - centre(left, right),
            centre(ipad.top, ipad.bottom()) - centre(top, bottom),
            (right - left) as f32,
            (bottom - top) as f32,
        )
    })
}

/// They share a stretch of edge, so the pointer can cross.
fn touch(a: &Screen, b: &Screen) -> bool {
    let beside =
        (a.right() == b.left || b.right() == a.left) && a.top < b.bottom() && b.top < a.bottom();
    let stacked =
        (a.bottom() == b.top || b.bottom() == a.top) && a.left < b.right() && b.left < a.right();
    beside || stacked
}

/// They share a piece of the desktop.
fn covers(a: &Screen, b: &Screen) -> bool {
    a.left < b.right() && b.left < a.right() && a.top < b.bottom() && b.top < a.bottom()
}

/// The PC's screens as they stand without the iPad. Between two of them, it
/// holds them apart, and Windows allows no gap: those beyond it move up to
/// the primary's. `None` when that doesn't bring them together.
fn without_ipad(screens: &[Screen]) -> Option<Vec<Screen>> {
    let ipad = screens.iter().find(|screen| screen.ipad)?;
    let mut apart: Vec<Screen> = screens.iter().filter(|s| !s.ipad).copied().collect();
    let primary = apart.iter().position(Screen::primary)?;
    let mut together = with_neighbours(&mut apart, primary);
    while !apart.is_empty() {
        let (left, top, right, bottom) = bounds(&together)?;
        let mut group = with_neighbours(&mut apart, 0);
        let (group_left, group_top, group_right, group_bottom) = bounds(&group)?;
        let (x, y) = if group_left >= ipad.right() {
            (right - group_left, 0)
        } else if group_right <= ipad.left {
            (left - group_right, 0)
        } else if group_top >= ipad.bottom() {
            (0, bottom - group_top)
        } else {
            (0, top - group_bottom)
        };
        for screen in &mut group {
            screen.left += x;
            screen.top += y;
        }
        if !group.iter().any(|a| together.iter().any(|b| touch(a, b))) {
            return None;
        }
        together.append(&mut group);
    }
    Some(together)
}

/// Takes the screen at `first` out of `screens`, with all that touch it, or
/// touch one that does.
fn with_neighbours(screens: &mut Vec<Screen>, first: usize) -> Vec<Screen> {
    let mut group = vec![screens.remove(first)];
    while let Some(next) = screens
        .iter()
        .position(|a| group.iter().any(|b| touch(a, b)))
    {
        group.push(screens.remove(next));
    }
    group
}

/// Whether the iPad's screen holds the PC's apart.
fn holds_apart(screens: &[Screen]) -> bool {
    without_ipad(screens).is_some_and(|pc| own(&pc) != own(screens))
}

/// Whether the iPad stands between the PC's monitors, on no side of them:
/// it holds them apart, or has one on either side. A third monitor can join
/// those two around it.
pub fn between(screens: &[Screen]) -> bool {
    holds_apart(screens) || has_left_and_right(screens) || has_above_and_below(screens)
}

/// The iPad has a monitor on its left and one on its right.
pub fn has_left_and_right(screens: &[Screen]) -> bool {
    let Some(ipad) = screens.iter().find(|screen| screen.ipad) else {
        return false;
    };
    let level = |s: &&Screen| !s.ipad && s.top < ipad.bottom() && ipad.top < s.bottom();
    let mut own = screens.iter().filter(level);
    own.clone().any(|s| s.right() <= ipad.left) && own.any(|s| s.left >= ipad.right())
}

/// The iPad has a monitor above it and one below it.
fn has_above_and_below(screens: &[Screen]) -> bool {
    let Some(ipad) = screens.iter().find(|screen| screen.ipad) else {
        return false;
    };
    let level = |s: &&Screen| !s.ipad && s.left < ipad.right() && ipad.left < s.right();
    let mut own = screens.iter().filter(level);
    own.clone().any(|s| s.bottom() <= ipad.top) && own.any(|s| s.top >= ipad.bottom())
}

/// Where the iPad's corner goes for `side`: against the PC screen that
/// reaches furthest that way, centred on it, so the pointer can cross and
/// no screen is covered.
pub(crate) fn spot(screens: &[Screen], side: Side) -> Option<(i32, i32)> {
    let ipad = screens.iter().find(|screen| screen.ipad)?;
    let own = screens.iter().filter(|screen| !screen.ipad);
    let edge = match side {
        Side::Left => own.min_by_key(|s| s.left),
        Side::Right => own.max_by_key(|s| s.right()),
        Side::Above => own.min_by_key(|s| s.top),
        Side::Below => own.max_by_key(|s| s.bottom()),
    }?;
    let x = edge.left + (edge.width - ipad.width) / 2;
    let y = edge.top + (edge.height - ipad.height) / 2;
    Some(match side {
        Side::Left => (edge.left - ipad.width, y),
        Side::Right => (edge.right(), y),
        Side::Above => (x, edge.top - ipad.height),
        Side::Below => (x, edge.bottom()),
    })
}

/// Where the iPad's corner goes when its screen becomes `width` by `height`,
/// for it to stay on its side: it grows and shrinks away from the PC's
/// screens. In the same change as the size, so that Windows never finds two
/// screens on top of each other and moves one of the PC's. `None` when the
/// corner stays, and between two of the PC's screens, where Windows decides.
pub fn corner_for(screens: &[Screen], (width, height): (i32, i32)) -> Option<(i32, i32)> {
    let side = side_now(screens)?;
    if holds_apart(screens) {
        return None;
    }
    let mut resized = screens.to_vec();
    let ipad = resized.iter_mut().find(|screen| screen.ipad)?;
    let before = *ipad;
    (ipad.width, ipad.height) = (width, height);
    match side {
        Side::Left => ipad.left = before.right() - width,
        Side::Above => ipad.top = before.bottom() - height,
        Side::Right | Side::Below => {}
    }
    let ipad = *ipad;
    let mut own = screens.iter().filter(|screen| !screen.ipad);
    let fits = own.clone().any(|s| touch(&ipad, s)) && !own.any(|s| covers(&ipad, s));
    let corner = if fits {
        (ipad.left, ipad.top)
    } else {
        spot(&resized, side)?
    };
    (corner != (before.left, before.top)).then_some(corner)
}

/// The arrangement once the iPad's screen is `size`: the PC's screens as
/// they stand. Between two of them it stays against the primary's, and those
/// beyond it follow its edge, as Windows allows neither a gap nor two
/// screens on top of each other. `None` when that leaves either.
fn resized(screens: &[Screen], (width, height): (i32, i32)) -> Option<Vec<Screen>> {
    let old = *screens.iter().find(|screen| screen.ipad)?;
    let mut ipad = Screen {
        width,
        height,
        ..old
    };
    let mut apart = own(screens);
    let mut after = Vec::new();
    if holds_apart(screens) {
        let primary = apart.iter().position(Screen::primary)?;
        after = with_neighbours(&mut apart, primary);
        let (left, top, ..) = bounds(&after)?;
        if old.right() <= left {
            ipad.left = old.right() - width;
        } else if old.bottom() <= top {
            ipad.top = old.bottom() - height;
        }
        while !apart.is_empty() {
            let mut group = with_neighbours(&mut apart, 0);
            let (left, top, right, bottom) = bounds(&group)?;
            let (x, y) = if left >= old.right() {
                (ipad.right() - old.right(), 0)
            } else if right <= old.left {
                (ipad.left - old.left, 0)
            } else if top >= old.bottom() {
                (0, ipad.bottom() - old.bottom())
            } else if bottom <= old.top {
                (0, ipad.top - old.top)
            } else {
                (0, 0)
            };
            for screen in &mut group {
                screen.left += x;
                screen.top += y;
            }
            after.append(&mut group);
        }
    } else if let Some(corner) = corner_for(screens, (width, height)) {
        (ipad.left, ipad.top) = corner;
    }
    after.append(&mut apart);
    after.push(ipad);
    let covered = after
        .iter()
        .enumerate()
        .any(|(at, a)| after[..at].iter().any(|b| covers(a, b)));
    let together = with_neighbours(&mut after.clone(), 0).len() == after.len();
    (together && !covered).then_some(after)
}

/// What a move needs from Windows or macOS.
pub trait Displays {
    /// An arrangement as Windows gave it, with what it needs to apply it.
    type Layout;
    /// The screens on the desktop now. `None` when Windows can't say.
    fn read(&mut self) -> Option<(Vec<Screen>, Self::Layout)>;
    /// `layout` with every screen's corner where `screens` has it, and
    /// nothing else changed.
    fn moved(&self, layout: &Self::Layout, screens: &[Screen]) -> Self::Layout;
    /// Whether two arrangements it read have the same screens on the same
    /// paths, each with the same modes and positions. Where it
    /// can't tell, the screens read with them decide.
    fn alike(&self, _a: &Self::Layout, _b: &Self::Layout) -> bool {
        true
    }
    /// Whether Windows would take `layout`. Changes nothing.
    fn check(&mut self, layout: &Self::Layout) -> Result<(), i32>;
    /// Change to `layout`, for now or, with `keep`, as the arrangement
    /// Windows saves for these screens.
    fn apply(&mut self, layout: &Self::Layout, keep: bool) -> Result<(), i32>;
}

/// Why the iPad did not move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotMoved {
    /// The desktop isn't the PC's screens with the iPad beside them.
    NotExtended,
    /// Windows refused, with this code. Nothing changed.
    Refused(i32),
    /// The screens were not as they should be after it, so the arrangement
    /// from before was put back.
    PutBack,
    /// As [`Self::PutBack`], and Windows refused the old arrangement too.
    Stuck(i32),
    /// Another screen came on meanwhile, or Windows couldn't say which are
    /// on. The arrangement would leave it out, so it was not applied.
    OtherScreens,
}

/// The PC's screens in one order, to compare two reads.
fn own(screens: &[Screen]) -> Vec<Screen> {
    let mut own: Vec<Screen> = screens.iter().filter(|s| !s.ipad).copied().collect();
    own.sort_by_key(|screen| screen.id);
    own
}

/// Every change Windows is asked for goes through here, but
/// [`keep_primary`]'s, which asks for the very screens it read: an
/// arrangement for `screens` turns off a screen it leaves out, and with
/// `keep` for good. So it is never applied while one is on that it doesn't
/// have.
fn apply<D: Displays>(
    displays: &mut D,
    screens: &[Screen],
    layout: &D::Layout,
    keep: bool,
) -> Result<(), NotMoved> {
    let has = |now: &Screen| screens.iter().any(|screen| screen.id == now.id);
    if !displays.read().is_some_and(|(now, _)| now.iter().all(has)) {
        return Err(NotMoved::OtherScreens);
    }
    displays.apply(layout, keep).map_err(NotMoved::Refused)
}

/// Put `before` back, the arrangement for `screens`. Why nothing moved.
fn put_back<D: Displays>(
    displays: &mut D,
    screens: &[Screen],
    before: &D::Layout,
    keep: bool,
) -> NotMoved {
    match apply(displays, screens, before, keep) {
        Ok(()) => NotMoved::PutBack,
        Err(NotMoved::Refused(code)) => NotMoved::Stuck(code),
        Err(error) => error,
    }
}

/// Whether two reads show the same screens.
fn same_screens(before: &[Screen], after: &[Screen]) -> bool {
    let ids = |screens: &[Screen]| {
        let mut ids: Vec<_> = screens.iter().map(|screen| screen.id).collect();
        ids.sort_unstable();
        ids
    };
    ids(before) == ids(after)
}

/// Whether two reads show the same screens, each at the same size.
fn same_sizes(before: &[Screen], after: &[Screen]) -> bool {
    let sizes = |screens: &[Screen]| {
        let mut sizes: Vec<_> = screens.iter().map(|s| (s.id, s.width, s.height)).collect();
        sizes.sort_unstable();
        sizes
    };
    sizes(before) == sizes(after)
}

/// Whether the desktop is the PC's screens with the iPad beside them: the
/// primary display is the PC's own, and no screen a copy of another.
/// Anything else is not ours to rearrange.
fn extended(screens: &[Screen]) -> bool {
    let copies = screens.iter().enumerate().any(|(at, a)| {
        screens[..at]
            .iter()
            .any(|b| (a.left, a.top) == (b.left, b.top))
    });
    let pc = own(screens);
    screens.len() == pc.len() + 1 && !copies && pc.iter().any(Screen::primary)
}

/// The iPad's screen changed its size, and Windows saved that. It was
/// `before`, when the PC's screens stood as they should: where Windows moved
/// one of them for it, they are put back. Whether they had to be. On an
/// error the change itself is undone, with everything as in `before`.
/// With another screen on by now, or one of them gone, nothing is touched:
/// what is right for these screens is Windows' to say.
pub fn keep_own<D: Displays>(
    displays: &mut D,
    before: &(Vec<Screen>, D::Layout),
    keep: bool,
) -> Result<bool, NotMoved> {
    let (screens, layout) = before;
    if !extended(screens) {
        return Ok(false);
    }
    let same = |now: &[Screen]| same_screens(screens, now);
    if let Some((now, current)) = displays.read().filter(|(now, _)| same(now)) {
        let size = now.iter().find(|s| s.ipad).map(|s| (s.width, s.height));
        let wanted = size.and_then(|size| resized(screens, size));
        let pc = own(wanted.as_ref().unwrap_or(screens));
        if size.is_some() && own(&now) == pc {
            return Ok(false);
        }
        let corners =
            |screens: &[Screen]| -> Vec<_> { screens.iter().map(|s| (s.left, s.top)).collect() };
        tracing::info!(
            before = ?corners(&own(screens)),
            now = ?corners(&own(&now)),
            wanted = ?corners(&pc),
            "Windows moved the PC's own screens for the second screen's new size"
        );
        if let Some(wanted) = wanted {
            let after = displays.moved(&current, &wanted);
            let applied =
                displays.check(&after).is_ok() && apply(displays, screens, &after, false).is_ok();
            let stands = applied
                && displays
                    .read()
                    .is_some_and(|(now, _)| same(&now) && own(&now) == pc);
            if stands {
                if keep {
                    let _ = apply(displays, screens, &after, true);
                }
                return Ok(true);
            }
        }
        if displays.read().is_some_and(|(now, _)| same(&now)) {
            return match put_back(displays, screens, layout, keep) {
                NotMoved::OtherScreens => Ok(false),
                error => Err(error),
            };
        }
    }
    tracing::info!(
        "Other screens are on after the second screen's change: leaving them as they are"
    );
    Ok(false)
}

/// Move the iPad to a side or a precise point. A simple side request
/// preserves the offset if the iPad is already on that side, unless it
/// stands between two of the PC's screens.
/// The screens as they are afterwards.
pub fn move_to<D: Displays>(
    displays: &mut D,
    target: impl Into<Placement>,
) -> Result<Vec<Screen>, NotMoved> {
    move_saved(displays, target.into(), true)
}

/// As [`move_to`], and not saved: for screens Windows has as they are for
/// now only, as after [`keep_primary`]. Saving would keep that too.
pub fn move_for_now<D: Displays>(
    displays: &mut D,
    target: impl Into<Placement>,
) -> Result<Vec<Screen>, NotMoved> {
    move_saved(displays, target.into(), false)
}

/// [`move_to`], saved with `keep`.
fn move_saved<D: Displays>(
    displays: &mut D,
    target: Placement,
    keep: bool,
) -> Result<Vec<Screen>, NotMoved> {
    let (screens, before) = displays.read().ok_or(NotMoved::NotExtended)?;
    if !extended(&screens) {
        return Err(NotMoved::NotExtended);
    }
    if let Placement::Fine(anchor) = target {
        let layout = FineLayout::new(&screens).ok_or(NotMoved::NotExtended)?;
        let position = layout.resolve(anchor).ok_or(NotMoved::OtherScreens)?;
        if layout.tablet == position.tablet {
            return Ok(screens);
        }
        let mut wanted = layout.monitors;
        wanted.push(position.tablet);
        let after = displays.moved(&before, &wanted);
        displays.check(&after).map_err(NotMoved::Refused)?;
        // A dock, resolution or primary display change during the drag must
        // never be overwritten by a move based on a stale layout.
        let same =
            |a: &[Screen], b: &[Screen]| a.len() == b.len() && a.iter().all(|s| b.contains(s));
        if !displays.read().is_some_and(|(now, _)| same(&now, &screens)) {
            return Err(NotMoved::OtherScreens);
        }
        displays.apply(&after, false).map_err(NotMoved::Refused)?;
        // Saving is a second display change. Verify both, including the
        // positions of the physical monitors. Don't replay an old layout
        // after a hotplug, resolution change or unreadable display list.
        let verify = |displays: &mut D, saved| {
            let (now, _) = displays.read().ok_or(NotMoved::OtherScreens)?;
            if !same_sizes(&screens, &now) {
                return Err(NotMoved::OtherScreens);
            }
            if !same(&now, &wanted) {
                if !displays.read().is_some_and(|(still, _)| same(&still, &now)) {
                    return Err(NotMoved::OtherScreens);
                }
                return Err(match displays.apply(&before, saved) {
                    Ok(()) => NotMoved::PutBack,
                    Err(code) => NotMoved::Stuck(code),
                });
            }
            Ok(now)
        };
        let now = verify(displays, false)?;
        // A refused save leaves the verified temporary layout in place.
        // The app still remembers the position for next time.
        return if keep && displays.apply(&after, true).is_ok() {
            verify(displays, true)
        } else {
            Ok(now)
        };
    }
    let side = target.side();
    let pc = own(&screens);
    // Screens that wouldn't come together are left to Windows.
    let pc = without_ipad(&screens).map_or(pc.clone(), |closed| own(&closed));
    if target == Placement::Side(side) && side_now(&screens) == Some(side) && !between(&screens) {
        return Ok(screens);
    }
    let mut wanted = pc.clone();
    wanted.extend(screens.iter().filter(|screen| screen.ipad));
    let at = spot(&wanted, side).ok_or(NotMoved::NotExtended)?;
    for ipad in wanted.iter_mut().filter(|screen| screen.ipad) {
        (ipad.left, ipad.top) = at;
    }
    let after = displays.moved(&before, &wanted);
    displays.check(&after).map_err(NotMoved::Refused)?;
    apply(displays, &screens, &after, false)?;
    let now = displays.read().map(|(screens, _)| screens);
    if let Some(now) = now
        .filter(|now| own(now) == pc && now.len() == screens.len() && side_now(now) == Some(side))
    {
        // Windows shows it already; refusing to save it only means it starts
        // from its old place next time, when this puts it back.
        if keep {
            let _ = apply(displays, &screens, &after, true);
        }
        return Ok(now);
    }
    Err(put_back(displays, &screens, &before, false))
}

/// No two screens with one corner: none is a copy of another.
fn apart(screens: &[Screen]) -> bool {
    screens.iter().enumerate().all(|(at, a)| {
        screens[..at]
            .iter()
            .all(|b| (a.left, a.top) != (b.left, b.top))
    })
}

/// Whether the screens and their arrangement are still `screens` and
/// `layout`, as read: nothing came, went, moved or changed its mode since.
fn unchanged<D: Displays>(displays: &mut D, screens: &[Screen], layout: &D::Layout) -> bool {
    displays
        .read()
        .is_some_and(|(now, current)| now == screens && displays.alike(&current, layout))
}

/// Windows made the second screen the primary display as it came on:
/// `before`, the PC's own screens read just before, had another. Put that
/// one back at the corner by moving every screen by the same amount, so
/// nothing else changes: each screen's size, mode and place beside the
/// others stay as they are. Only for the screens of `before` exactly, each
/// where it was beside the others, and one second screen more. Not saved:
/// Windows keeps its own arrangement for these screens, and the user's.
/// Nothing is written unless `go` still says so once Windows has checked
/// the change, and the screens are still as read, modes included. If
/// something else moved after the write, leave the newer layout alone.
/// Whether it moved them; `NotExtended` when the screens are not those, or
/// not yet, and nothing changed.
pub fn keep_primary<D: Displays>(
    displays: &mut D,
    before: &[Screen],
    go: impl Fn() -> bool,
) -> Result<bool, NotMoved> {
    let primaries: Vec<&Screen> = before.iter().filter(|s| s.primary()).collect();
    if before.is_empty() || before.iter().any(|s| s.ipad) || primaries.len() != 1 {
        return Err(NotMoved::NotExtended);
    }
    if !apart(before) {
        return Err(NotMoved::NotExtended);
    }
    let main = *primaries[0];
    let (now, layout) = displays.read().ok_or(NotMoved::NotExtended)?;
    let ipads: Vec<&Screen> = now.iter().filter(|s| s.ipad).collect();
    if ipads.len() != 1 || !same_sizes(&own(before), &own(&now)) || !apart(&now) {
        return Err(NotMoved::NotExtended);
    }
    if !ipads[0].primary() {
        return Ok(false);
    }
    let at = own(&now)
        .into_iter()
        .find(|s| s.id == main.id)
        .ok_or(NotMoved::NotExtended)?;
    let mut wanted = now.clone();
    for screen in &mut wanted {
        screen.left -= at.left;
        screen.top -= at.top;
    }
    // The PC's screens stand beside each other as before.
    if own(&wanted) != own(before) {
        return Err(NotMoved::NotExtended);
    }
    let after = displays.moved(&layout, &wanted);
    displays.check(&after).map_err(NotMoved::Refused)?;
    // Checking takes time: a Stop, a mode change or another change of the
    // screens meanwhile wins.
    if !unchanged(displays, &now, &layout) || !go() {
        return Err(NotMoved::NotExtended);
    }
    displays.apply(&after, false).map_err(NotMoved::Refused)?;
    let read = displays.read();
    let stands = read.as_ref().is_some_and(|(read, _)| {
        same_screens(&now, read)
            && own(read) == own(before)
            && read
                .iter()
                .filter(|s| s.ipad)
                .eq(wanted.iter().filter(|s| s.ipad))
    });
    if stands {
        return Ok(true);
    }
    // Even with identical modes, a different position can be a fresh
    // user arrangement. There is no safe rollback to a stale snapshot.
    Err(NotMoved::OtherScreens)
}

/// The side each iPad was put on, by the id it sends when it connects.
#[derive(Debug, Default)]
struct Sides {
    chosen: BTreeMap<u64, Placement>,
    path: Option<PathBuf>,
    saver: Arc<RecordSaver>,
}

impl Sides {
    fn open(path: PathBuf) -> Self {
        Self {
            chosen: load(&path),
            path: Some(path),
            saver: Default::default(),
        }
    }

    fn set(&mut self, ipad: u64, side: Option<Placement>) {
        // An iPad that sent no id can't be told from another.
        if ipad == 0 {
            return;
        }
        let before = match side {
            Some(side) => self.chosen.insert(ipad, side),
            None => self.chosen.remove(&ipad),
        };
        if before == side {
            return;
        }
        if let (Some(path), Ok(text)) = (&self.path, serde_json::to_string(&self.chosen)) {
            self.saver.queue(path.clone(), text);
        }
    }
}

/// None when the file is missing or unreadable. A side this version doesn't
/// know is dropped; the rest are kept.
fn load(path: &Path) -> BTreeMap<u64, Placement> {
    let saved: BTreeMap<u64, serde_json::Value> = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    saved
        .into_iter()
        .filter_map(|(ipad, side)| Some((ipad, serde_json::from_value(side).ok()?)))
        .collect()
}

/// What the user asked for just now and Windows didn't do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failed {
    Move,
    /// A turn, or another text size.
    Size,
}

/// The desk as the home page shows it, and what the user asked of it.
#[derive(Debug, Default)]
pub struct Desk(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    screens: Vec<Screen>,
    names: Vec<MonitorName>,
    /// The iPad they were read with.
    ipad: Option<u64>,
    /// Counts the moves asked for and done, so a read that began before one
    /// doesn't bring the old picture back after it.
    moves: u64,
    /// The side the user asked for, until Windows has it.
    asked: Option<Placement>,
    requested_for: Option<u64>,
    failed: Option<(Failed, Instant)>,
    /// The iPad whose side was last looked up for its screen.
    placed: Option<u64>,
    sides: Sides,
}

impl Desk {
    /// Read the remembered sides from the app data folder `dir`.
    pub fn open(&self, dir: &Path) {
        self.0.lock().sides = Sides::open(dir.join(SIDE_RECORD));
    }

    /// The screens as last read.
    pub fn screens(&self) -> Vec<Screen> {
        self.0.lock().screens.clone()
    }

    /// What Windows calls the monitors, as last read.
    pub fn names(&self) -> Vec<MonitorName> {
        self.0.lock().names.clone()
    }

    pub fn named(&self, names: Vec<MonitorName>) {
        self.0.lock().names = names;
    }

    /// The side `ipad` is on, or on its way to. Before it has a place on the
    /// desktop, the side it had last time.
    pub fn side(&self, ipad: u64) -> Side {
        let state = self.0.lock();
        let saved = state.sides.chosen.get(&ipad).copied();
        state
            .asked
            .map(Placement::side)
            .or_else(|| {
                saved
                    .filter(|p| matches!(p, Placement::Fine(_)) && p.matches(&state.screens))
                    .map(Placement::side)
            })
            .or_else(|| side_now(&state.screens))
            .or_else(|| saved.map(Placement::side))
            .unwrap_or(Side::Right)
    }

    /// Whether the iPad stands between the PC's monitors, and isn't on its
    /// way to a side.
    pub fn between(&self) -> bool {
        let state = self.0.lock();
        state.asked.is_none() && between(&state.screens)
    }

    /// What the user asked for just now and didn't get.
    pub fn failed(&self) -> Option<Failed> {
        let (failed, at) = self.0.lock().failed?;
        (at.elapsed() < FAILED_FOR).then_some(failed)
    }

    /// How a change of size the user asked for went.
    pub(crate) fn resized(&self, done: bool) {
        self.0.lock().failed = (!done).then(|| (Failed::Size, Instant::now()));
    }

    /// As after a move the system refused, for a test of the window.
    pub fn fail_for_test(&self) {
        self.0.lock().failed = Some((Failed::Move, Instant::now()));
    }

    /// An iPad connected: what happened before it no longer matters.
    pub(crate) fn connected(&self) {
        self.0.lock().failed = None;
    }

    /// The side the user moved `ipad` to, if they ever did.
    pub(crate) fn chosen(&self, ipad: u64) -> Option<Side> {
        self.placement(ipad).map(Placement::side)
    }

    pub(crate) fn placement(&self, ipad: u64) -> Option<Placement> {
        self.0.lock().sides.chosen.get(&ipad).copied()
    }

    /// The side to give `ipad` when its screen comes up: only one the user
    /// moved it to.
    pub(crate) fn remembered(&self, ipad: u64) -> Option<Placement> {
        let mut state = self.0.lock();
        state.placed = Some(ipad);
        state.sides.chosen.get(&ipad).copied()
    }

    /// Whether the screen stands where `ipad`'s was put. Another iPad's may
    /// be somewhere else.
    pub(crate) fn placed_for(&self, ipad: u64) -> bool {
        self.0.lock().placed == Some(ipad)
    }

    /// The user put the iPad on `side`.
    #[cfg(test)]
    pub(crate) fn ask(&self, side: Side) {
        self.ask_for(None, side.into());
    }

    pub(crate) fn ask_for(&self, ipad: Option<u64>, target: Placement) {
        let mut state = self.0.lock();
        let was_fine =
            ipad.is_some_and(|id| matches!(state.sides.chosen.get(&id), Some(Placement::Fine(_))));
        state.asked = Some(match target {
            Placement::Side(side) if was_fine => Placement::Reset(side),
            other => other,
        });
        state.requested_for = ipad;
        state.failed = None;
        state.moves += 1;
    }

    pub(crate) fn asked(&self) -> Option<Side> {
        self.0.lock().asked.map(Placement::side)
    }

    /// A queued drag belongs to the device that was visible at the time.
    pub(crate) fn pending(&self, ipad: Option<u64>) -> Option<Placement> {
        let mut state = self.0.lock();
        if state.requested_for.is_some() && state.requested_for != ipad {
            state.asked = None;
            state.requested_for = None;
        }
        state.asked
    }

    /// How moving `ipad` to `side` went. `None` once it left: nobody waits
    /// for the move any more.
    pub(crate) fn done(
        &self,
        ipad: Option<u64>,
        side: impl Into<Placement>,
        result: &Result<Vec<Screen>, NotMoved>,
    ) {
        let side = side.into();
        let mut state = self.0.lock();
        state.moves += 1;
        if let Ok(screens) = result {
            state.screens = screens.clone();
        }
        // The user may have moved it on meanwhile: that move decides.
        if state.asked == Some(side)
            && (ipad.is_none() || state.requested_for.is_none() || state.requested_for == ipad)
        {
            state.asked = None;
            state.requested_for = None;
            if let Some(ipad) = ipad {
                match result {
                    Ok(_) => state.sides.set(
                        ipad,
                        Some(match side {
                            Placement::Reset(side) => Placement::Side(side),
                            other => other,
                        }),
                    ),
                    Err(_) => state.failed = Some((Failed::Move, Instant::now())),
                }
            }
        }
    }

    fn moves(&self) -> u64 {
        self.0.lock().moves
    }

    /// What a read that began at `moves` saw. `ipad` is the one whose screen
    /// is up: once the user has moved it, a side it was given in Windows'
    /// own settings replaces the remembered one. Put between two monitors
    /// there, it has no side any more, and Windows remembers the place. Only
    /// then has it moved while every screen kept its size: after a change of
    /// size, Windows puts it where it fits.
    pub fn seen(&self, moves: u64, screens: Vec<Screen>, ipad: Option<u64>) {
        let mut state = self.0.lock();
        if state.moves != moves || state.asked.is_some() {
            return;
        }
        let place = |screens: &[Screen]| Some((side_now(screens)?, between(screens)));
        if let (Some(ipad), Some(now)) = (ipad, place(&screens)) {
            let comparable = state.ipad == Some(ipad) && same_sizes(&state.screens, &screens);
            let moved = comparable && place(&state.screens) != Some(now);
            let (side, between) = now;
            if matches!(state.sides.chosen.get(&ipad), Some(Placement::Fine(_))) {
                // An external adjustment along the same edge also counts.
                // Keep the saved anchor across a missing monitor or resize.
                if comparable
                    && own(&state.screens) == own(&screens)
                    && state.screens.iter().find(|s| s.ipad) != screens.iter().find(|s| s.ipad)
                {
                    if let Some(layout) = FineLayout::new(&screens) {
                        let at = layout.current();
                        if at.tablet == layout.tablet {
                            state.sides.set(ipad, Some(at.placement()));
                        }
                    }
                }
            } else if moved && state.sides.chosen.contains_key(&ipad) {
                state.sides.set(ipad, (!between).then_some(side.into()));
            }
        }
        state.screens = screens;
        state.ipad = ipad;
    }

    /// Whether the remembered sides are on disk, waiting up to `wait`.
    pub(crate) fn flush(&self, wait: Duration) -> bool {
        let saver = self.0.lock().sides.saver.clone();
        saver.flush(wait)
    }
}

/// Read the screens again, on a thread of their own: the answer can be held
/// up while a display comes or goes.
pub fn refresh(shared: &crate::control::SharedControl) {
    // A window under test shows the screens it was given, not this Mac's:
    // only the app itself opens the desk.
    #[cfg(target_os = "macos")]
    if shared.desk.0.lock().sides.path.is_none() {
        return;
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        #[cfg(target_os = "macos")]
        use crate::capture::device_on_second_screen as ipad_on_it;
        #[cfg(windows)]
        use crate::capture::second_screen::ipad_on_it;
        #[cfg(target_os = "macos")]
        use mac_impl::Mac as Now;
        use std::sync::atomic::{AtomicBool, Ordering};
        #[cfg(windows)]
        use windows_impl::Windows as Now;
        static READING: AtomicBool = AtomicBool::new(false);
        if READING.swap(true, Ordering::SeqCst) {
            return;
        }
        let shared = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("desk-read".into())
            .spawn(move || {
                let moves = shared.desk.moves();
                if let Some((screens, layout)) = Now.read() {
                    #[cfg(windows)]
                    shared.desk.named(layout.names());
                    #[cfg(not(windows))]
                    drop(layout);
                    let ipad = ipad_on_it(&shared);
                    #[cfg(target_os = "macos")]
                    let ipad = settled(ipad, crate::capture::placing_second_screen());
                    shared.desk.seen(moves, screens, ipad);
                }
                READING.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            READING.store(false, Ordering::SeqCst);
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (shared, Desk::moves);
}

/// The device whose place on the desk is the user's choice: until its screen
/// stands where they put it, macOS moves it.
#[cfg(target_os = "macos")]
fn settled(device: Option<u64>, placing: bool) -> Option<u64> {
    device.filter(|_| !placing)
}

#[cfg(target_os = "macos")]
pub(crate) use mac_impl::Mac;

#[cfg(target_os = "macos")]
mod mac_impl {
    use std::time::{Duration, Instant};

    use objc2_core_graphics::{
        CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration,
        CGConfigureDisplayOrigin, CGConfigureOption, CGDisplayConfigRef, CGDisplayModelNumber,
        CGDisplayVendorNumber, CGError, CGGetActiveDisplayList,
    };

    use super::Screen;
    use crate::input::mac::cg::live_bounds;
    use crate::virtual_display::{PRODUCT_ID, VENDOR_ID};

    /// More screens than a Mac has.
    const MOST: usize = 32;
    /// macOS may show a new arrangement a moment after it took it.
    const SETTLES: Duration = Duration::from_secs(1);

    pub(crate) struct Mac;

    /// Where each display's corner is, by its ID.
    type Corners = Vec<(u32, (i32, i32))>;

    fn done(error: CGError) -> Result<(), i32> {
        match error {
            CGError::Success => Ok(()),
            error => Err(error.0),
        }
    }

    /// The screens with a desktop of their own: one that mirrors another
    /// isn't listed.
    fn screens() -> Option<Vec<Screen>> {
        let (mut ids, mut count) = ([0; MOST], 0);
        // SAFETY: `ids` has room for `MOST` displays, and both live through
        // the call.
        done(unsafe { CGGetActiveDisplayList(MOST as u32, ids.as_mut_ptr(), &mut count) }).ok()?;
        ids.iter()
            .take(count as usize)
            .map(|&id| {
                let bounds = live_bounds(id)?;
                Some(Screen {
                    id: (0, id),
                    ipad: CGDisplayVendorNumber(id) == VENDOR_ID
                        && CGDisplayModelNumber(id) == PRODUCT_ID,
                    left: bounds.x.round() as i32,
                    top: bounds.y.round() as i32,
                    width: bounds.width.round() as i32,
                    height: bounds.height.round() as i32,
                })
            })
            .collect()
    }

    /// `CGConfigureDisplayOrigin`: the display, then how far right and how
    /// far down.
    type SetOrigin = unsafe extern "C-unwind" fn(CGDisplayConfigRef, u32, i32, i32) -> CGError;

    /// Gives every screen its corner in `config`.
    ///
    /// # Safety
    /// `config` must be one that `set` takes.
    unsafe fn place(
        config: CGDisplayConfigRef,
        corners: &Corners,
        set: SetOrigin,
    ) -> Result<(), i32> {
        corners
            .iter()
            .try_for_each(|&(id, (x, y))| done(unsafe { set(config, id, x, y) }))
    }

    /// How long a new arrangement stays: with `keep` until the user signs
    /// out, and without it macOS goes back by itself when this process ends.
    /// Never for good, which would write it to macOS' settings.
    fn lasts(keep: bool) -> CGConfigureOption {
        if keep {
            CGConfigureOption::ForSession
        } else {
            CGConfigureOption::ForAppOnly
        }
    }

    fn corners(screens: &[Screen]) -> Corners {
        screens.iter().map(|s| (s.id.1, (s.left, s.top))).collect()
    }

    impl super::Displays for Mac {
        type Layout = Corners;

        fn read(&mut self) -> Option<(Vec<Screen>, Corners)> {
            let screens = screens()?;
            let layout = corners(&screens);
            Some((screens, layout))
        }

        fn moved(&self, _: &Corners, screens: &[Screen]) -> Corners {
            corners(screens)
        }

        /// macOS has no such question.
        fn check(&mut self, _: &Corners) -> Result<(), i32> {
            Ok(())
        }

        /// Every screen is named with its corner, so that none is pushed
        /// along.
        fn apply(&mut self, layout: &Corners, keep: bool) -> Result<(), i32> {
            let mut config = std::ptr::null_mut();
            // SAFETY: `config` is what the first call gives, used on this
            // thread only, and not after the call that ends it.
            unsafe {
                done(CGBeginDisplayConfiguration(&mut config))?;
                if let Err(code) = place(config, layout, CGConfigureDisplayOrigin) {
                    CGCancelDisplayConfiguration(config);
                    return Err(code);
                }
                done(CGCompleteDisplayConfiguration(config, lasts(keep)))?;
            }
            let until = Instant::now() + SETTLES;
            while screens().is_none_or(|now| corners(&now) != *layout) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::RefCell;

        thread_local! {
            static SET: RefCell<Corners> = const { RefCell::new(Vec::new()) };
        }

        /// Takes what `CGConfigureDisplayOrigin` takes, and moves nothing.
        unsafe extern "C-unwind" fn note(
            _: CGDisplayConfigRef,
            id: u32,
            right: i32,
            down: i32,
        ) -> CGError {
            SET.with_borrow_mut(|set| set.push((id, (right, down))));
            if id == 9 {
                CGError::Failure
            } else {
                CGError::Success
            }
        }

        #[test]
        fn an_arrangement_is_never_saved_for_good() {
            assert_eq!(lasts(true), CGConfigureOption::ForSession);
            assert_eq!(lasts(false), CGConfigureOption::ForAppOnly);
        }

        #[test]
        fn a_screen_goes_as_far_right_and_down_as_it_should() {
            let screen = |id, left, top| Screen {
                id: (0, id),
                ipad: id == 2,
                left,
                top,
                width: 1512,
                height: 982,
            };
            let layout = corners(&[screen(1, 0, 0), screen(2, 1512, -300)]);
            let screens = [screen(1, 0, 0), screen(2, -1335, 40)];
            let moved = super::super::Displays::moved(&Mac, &layout, &screens);
            // SAFETY: `note` takes any configuration.
            let place = |corners| unsafe { place(std::ptr::null_mut(), corners, note) };
            assert_eq!(place(&moved), Ok(()));
            assert_eq!(SET.take(), [(1, (0, 0)), (2, (-1335, 40))]);
            assert_eq!(
                place(&vec![(9, (0, 0)), (1, (0, 0))]),
                Err(CGError::Failure.0)
            );
            assert_eq!(SET.take(), [(9, (0, 0))], "the rest isn't tried");
        }
    }
}

#[cfg(windows)]
pub(crate) use windows_impl::Windows;

#[cfg(windows)]
mod windows_impl {
    use super::Screen;
    use windows::Win32::Devices::Display::{
        SetDisplayConfig, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE,
        DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
        DISPLAYCONFIG_PATH_INFO, QDC_ONLY_ACTIVE_PATHS, SDC_APPLY, SDC_SAVE_TO_DATABASE,
        SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VALIDATE, SET_DISPLAY_CONFIG_FLAGS,
    };
    use windows::Win32::Foundation::{POINT, POINTL};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONULL,
    };
    use windows::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };

    pub(crate) struct Windows;

    pub(crate) struct Layout {
        paths: Vec<DISPLAYCONFIG_PATH_INFO>,
        modes: Vec<DISPLAYCONFIG_MODE_INFO>,
        /// Each screen's source mode in `modes`, by [`Screen::id`].
        sources: Vec<((u64, u32), usize)>,
    }

    impl Layout {
        pub(super) fn names(&self) -> Vec<super::MonitorName> {
            self.paths
                .iter()
                .filter_map(|path| {
                    let (name, built_in) = crate::vdd_snapshot::monitor_name(path);
                    Some(super::MonitorName {
                        id: (
                            crate::vdd_snapshot::luid_value(path.targetInfo.adapterId),
                            path.targetInfo.id,
                        ),
                        device: crate::gpu_preference::source_name(path)?,
                        name,
                        built_in,
                    })
                })
                .collect()
        }
    }

    fn same_path(a: &DISPLAYCONFIG_PATH_INFO, b: &DISPLAYCONFIG_PATH_INFO) -> bool {
        let (s, t) = (&a.sourceInfo, &a.targetInfo);
        let (x, y) = (&b.sourceInfo, &b.targetInfo);
        // QueryDisplayConfig uses the entire index without VIRTUAL_MODE_AWARE.
        a.flags == b.flags
            && s.adapterId == x.adapterId
            && s.id == x.id
            && s.statusFlags == x.statusFlags
            && unsafe { s.Anonymous.modeInfoIdx == x.Anonymous.modeInfoIdx }
            && t.adapterId == y.adapterId
            && t.id == y.id
            && t.statusFlags == y.statusFlags
            && unsafe { t.Anonymous.modeInfoIdx == y.Anonymous.modeInfoIdx }
            && t.outputTechnology == y.outputTechnology
            && t.rotation == y.rotation
            && t.scaling == y.scaling
            && t.refreshRate == y.refreshRate
            && t.scanLineOrdering == y.scanLineOrdering
            && t.targetAvailable == y.targetAvailable
    }

    fn same_mode(a: &DISPLAYCONFIG_MODE_INFO, b: &DISPLAYCONFIG_MODE_INFO) -> bool {
        if a.infoType != b.infoType || a.adapterId != b.adapterId || a.id != b.id {
            return false;
        }
        // SAFETY: both discriminants agree. Read only the fields of the
        // reported member. The rest of the union need not be initialized.
        unsafe {
            match a.infoType {
                DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE => {
                    a.Anonymous.sourceMode == b.Anonymous.sourceMode
                }
                DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE => {
                    a.Anonymous.desktopImageInfo == b.Anonymous.desktopImageInfo
                }
                DISPLAYCONFIG_MODE_INFO_TYPE_TARGET => {
                    let x = &a.Anonymous.targetMode.targetVideoSignalInfo;
                    let y = &b.Anonymous.targetMode.targetVideoSignalInfo;
                    x.pixelRate == y.pixelRate
                        && x.hSyncFreq == y.hSyncFreq
                        && x.vSyncFreq == y.vSyncFreq
                        && x.activeSize == y.activeSize
                        && x.totalSize == y.totalSize
                        && x.Anonymous.videoStandard == y.Anonymous.videoStandard
                        && x.scanLineOrdering == y.scanLineOrdering
                }
                _ => false,
            }
        }
    }

    #[test]
    fn only_the_active_mode_member_and_the_real_paths_must_match() {
        let path = DISPLAYCONFIG_PATH_INFO::default();
        let mut other = path;
        other.targetInfo.refreshRate.Numerator = 120;
        assert!(!same_path(&path, &other));
        let mut other = path;
        other.sourceInfo.Anonymous.modeInfoIdx = 17;
        assert!(!same_path(&path, &other));
        let mode = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            ..Default::default()
        };
        let mut other = mode;
        // Leave a different value in the unused tail of the union.
        other
            .Anonymous
            .targetMode
            .targetVideoSignalInfo
            .scanLineOrdering =
            windows::Win32::Devices::Display::DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
        other.Anonymous.sourceMode = Default::default();
        assert!(same_mode(&mode, &other));
        other.Anonymous.sourceMode.position.x = 10;
        assert!(!same_mode(&mode, &other));
        let target = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
            ..Default::default()
        };
        let mut other = target;
        other
            .Anonymous
            .targetMode
            .targetVideoSignalInfo
            .vSyncFreq
            .Numerator = 120;
        assert!(!same_mode(&target, &other));
        assert!(!same_mode(&target, &mode));
        assert!(!same_mode(&Default::default(), &Default::default()));
    }

    /// A path's source mode. Without QDC_VIRTUAL_MODE_AWARE the index is the
    /// whole field.
    fn source(path: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> Option<usize> {
        let index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        (modes.get(index)?.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE).then_some(index)
    }

    /// The screen whose corner is at `corner`, as it stands: a turned one
    /// with its sides swapped.
    fn size_at(corner: (i32, i32)) -> Option<(i32, i32)> {
        let point = POINT {
            x: corner.0,
            y: corner.1,
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // In real pixels, as the arrangement counts them, whatever the
        // calling thread asked Windows for.
        let found = unsafe {
            let before = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let found = GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONULL), &mut info);
            SetThreadDpiAwarenessContext(before);
            found.as_bool()
        };
        let rect = info.rcMonitor;
        (found && (rect.left, rect.top) == corner)
            .then(|| (rect.right - rect.left, rect.bottom - rect.top))
    }

    fn set(layout: &Layout, flags: SET_DISPLAY_CONFIG_FLAGS) -> Result<(), i32> {
        match unsafe {
            SetDisplayConfig(
                Some(layout.paths.as_slice()),
                Some(layout.modes.as_slice()),
                SDC_USE_SUPPLIED_DISPLAY_CONFIG | flags,
            )
        } {
            0 => Ok(()),
            code => Err(code),
        }
    }

    impl super::Displays for Windows {
        type Layout = Layout;

        fn read(&mut self) -> Option<(Vec<Screen>, Layout)> {
            let (paths, modes) = crate::vdd_snapshot::display_config(QDC_ONLY_ACTIVE_PATHS)?;
            let mut screens = Vec::new();
            let mut sources = Vec::new();
            for path in &paths {
                let index = source(path, &modes)?;
                let position = unsafe { modes[index].Anonymous.sourceMode.position };
                let (width, height) = size_at((position.x, position.y))?;
                let virtual_display =
                    crate::vdd_snapshot::is_vdd_monitor(&crate::vdd_snapshot::monitor_path(path));
                let id = (
                    crate::vdd_snapshot::luid_value(path.targetInfo.adapterId),
                    path.targetInfo.id,
                );
                sources.push((id, index));
                screens.push(Screen {
                    id,
                    ipad: virtual_display,
                    left: position.x,
                    top: position.y,
                    width,
                    height,
                });
            }
            Some((
                screens,
                Layout {
                    paths,
                    modes,
                    sources,
                },
            ))
        }

        fn moved(&self, layout: &Layout, screens: &[Screen]) -> Layout {
            let mut modes = layout.modes.clone();
            for (id, index) in &layout.sources {
                if let Some(screen) = screens.iter().find(|screen| screen.id == *id) {
                    // Checked to be a source mode when it was read.
                    modes[*index].Anonymous.sourceMode.position = POINTL {
                        x: screen.left,
                        y: screen.top,
                    };
                }
            }
            Layout {
                paths: layout.paths.clone(),
                modes,
                sources: layout.sources.clone(),
            }
        }

        fn alike(&self, a: &Layout, b: &Layout) -> bool {
            a.sources == b.sources
                && a.paths.len() == b.paths.len()
                && a.paths.iter().zip(&b.paths).all(|(a, b)| same_path(a, b))
                && a.modes.len() == b.modes.len()
                && a.modes.iter().zip(&b.modes).all(|(a, b)| same_mode(a, b))
        }

        fn check(&mut self, layout: &Layout) -> Result<(), i32> {
            set(layout, SDC_VALIDATE)
        }

        fn apply(&mut self, layout: &Layout, keep: bool) -> Result<(), i32> {
            let mut flags = SDC_APPLY;
            if crate::vdd::save_display_change(keep) {
                flags |= SDC_SAVE_TO_DATABASE;
            }
            let result = set(layout, flags);
            super::CHANGES.fetch_add(1, super::Ordering::Relaxed);
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn screen(id: u32, left: i32, top: i32, width: i32, height: i32) -> Screen {
        Screen {
            id: (1, id),
            ipad: false,
            left,
            top,
            width,
            height,
        }
    }

    fn ipad(left: i32, top: i32) -> Screen {
        Screen {
            ipad: true,
            ..screen(99, left, top, 2420, 1668)
        }
    }

    /// Windows, keeping the screens in memory. `twist` changes what an
    /// apply really leaves, as a driver with a mind of its own would.
    struct Fake {
        now: Vec<Screen>,
        saved: Vec<Screen>,
        refuses: bool,
        twist: Option<fn(&mut Vec<Screen>)>,
        slip_on_save: bool,
        /// A monitor comes on after this many more reads.
        wakes: Option<(usize, Screen)>,
        /// Windows can't say after this many more reads.
        blind: Option<usize>,
        applied: usize,
        /// A screen that was on wasn't in what was applied.
        left_out: bool,
    }

    impl Fake {
        fn new(screens: &[Screen]) -> Self {
            Self {
                now: screens.to_vec(),
                saved: screens.to_vec(),
                refuses: false,
                twist: None,
                slip_on_save: false,
                wakes: None,
                blind: None,
                applied: 0,
                left_out: false,
            }
        }
    }

    impl Displays for Fake {
        type Layout = Vec<Screen>;

        fn read(&mut self) -> Option<(Vec<Screen>, Vec<Screen>)> {
            if let Some((left, monitor)) = self.wakes.take() {
                match left.checked_sub(1) {
                    Some(left) => self.wakes = Some((left, monitor)),
                    None => self.now.push(monitor),
                }
            }
            if let Some(left) = &mut self.blind {
                *left = left.checked_sub(1)?;
            }
            Some((self.now.clone(), self.now.clone()))
        }

        fn moved(&self, layout: &Vec<Screen>, screens: &[Screen]) -> Vec<Screen> {
            let mut layout = layout.clone();
            for screen in &mut layout {
                *screen = *screens.iter().find(|s| s.id == screen.id).unwrap();
            }
            layout
        }

        fn check(&mut self, _: &Vec<Screen>) -> Result<(), i32> {
            if self.refuses {
                Err(1610)
            } else {
                Ok(())
            }
        }

        fn apply(&mut self, layout: &Vec<Screen>, keep: bool) -> Result<(), i32> {
            self.applied += 1;
            let has = |now: &Screen| layout.iter().any(|screen| screen.id == now.id);
            self.left_out |= !self.now.iter().all(has);
            self.now = layout.clone();
            if keep {
                if std::mem::take(&mut self.slip_on_save) {
                    self.now[0].left += 1;
                }
                self.saved = self.now.clone();
            }
            if let Some(twist) = self.twist.take() {
                twist(&mut self.now);
            }
            Ok(())
        }
    }

    const SIDES: [Side; 4] = [Side::Left, Side::Right, Side::Above, Side::Below];

    fn stepped_desk() -> [Screen; 3] {
        [
            screen(1, 0, 0, 1080, 1920),
            screen(2, 1080, 0, 1920, 1080),
            Screen {
                ipad: true,
                ..screen(3, 0, 1920, 960, 720)
            },
        ]
    }

    #[test]
    fn below_a_shorter_monitor_in_the_inside_corner() {
        let desk = stepped_desk();
        let layout = FineLayout::new(&desk).unwrap();
        let at = layout.nearest(1297, 1100, 0, None);
        assert_eq!((at.monitor, at.side), (desk[1], Side::Below));
        assert_eq!((at.offset(), at.crossing()), (217, 960));
        assert_eq!(layout.on(desk[1], Side::Below, -600).unwrap().offset(), 0);
        assert!(layout.on(desk[1], Side::Left, 0).is_none());
        let mut fake = Fake::new(&desk);
        let result = move_to(&mut fake, at.placement()).unwrap();
        assert_eq!(
            result,
            [
                desk[0],
                desk[1],
                Screen {
                    left: 1297,
                    top: 1080,
                    ..desk[2]
                }
            ]
        );
        assert_eq!(fake.saved, result);
        assert_eq!(fake.applied, 2);
        move_to(&mut fake, at.placement()).unwrap();
        assert_eq!(fake.applied, 2, "already there");
        let next = layout.on(desk[1], Side::Below, at.offset() + 1).unwrap();
        assert_eq!(move_to(&mut fake, next.placement()).unwrap()[2].left, 1298);
        let centred = move_to(&mut fake, Placement::Reset(Side::Below)).unwrap();
        assert_eq!((centred[2].left, centred[2].top), (60, 1920));
    }

    #[test]
    fn every_legal_offset_is_reachable_even_across_a_split_edge() {
        let desk = [
            screen(1, 0, 0, 15, 8),
            screen(2, 4, 8, 3, 6),
            screen(3, -6, -5, 6, 7),
            screen(4, 9, 8, 3, 3),
            Screen {
                ipad: true,
                ..screen(9, 15, 3, 3, 4)
            },
        ];
        let layout = FineLayout::new(&desk).unwrap();
        for &monitor in &layout.monitors {
            for side in SIDES {
                for offset in -25..=25 {
                    let mut ipad = layout.tablet;
                    (ipad.left, ipad.top) = match side {
                        Side::Left => (monitor.left - ipad.width, monitor.top + offset),
                        Side::Right => (monitor.right(), monitor.top + offset),
                        Side::Above => (monitor.left + offset, monitor.top - ipad.height),
                        Side::Below => (monitor.left + offset, monitor.bottom()),
                    };
                    let legal =
                        touch(&monitor, &ipad) && !layout.monitors.iter().any(|m| covers(m, &ipad));
                    let candidate = layout.on(monitor, side, offset);
                    assert_eq!(candidate.is_some_and(|p| p.tablet == ipad), legal);
                    if legal {
                        assert_eq!(layout.nearest(ipad.left, ipad.top, 0, None).tablet, ipad);
                    }
                    if let Some(p) = candidate {
                        assert!(p.crossing() > 0);
                        assert!(layout.monitors.iter().all(|s| !covers(s, &p.tablet)));
                    }
                }
            }
        }
    }

    #[test]
    fn keyboard_can_reach_both_sides_of_a_blocked_edge_without_covering_a_monitor() {
        let desk = [
            screen(1, 0, 0, 3840, 2160),
            screen(2, 1440, 2160, 960, 720),
            Screen {
                ipad: true,
                ..screen(3, 0, 2160, 960, 720)
            },
        ];
        let layout = FineLayout::new(&desk).unwrap();
        let left = layout.on(desk[0], Side::Below, 480).unwrap();
        let right = layout.on(desk[0], Side::Below, 2400).unwrap();
        assert_eq!(layout.nudge(left, 1), right);
        assert_eq!(layout.nudge(right, -1), left);
        assert_eq!(layout.nudge(left, -1).offset(), 479);
        assert_eq!(layout.nudge(right, 10).offset(), 2410);
        assert_eq!(layout.nudge(left, 0), left);
        let last = layout.on(desk[0], Side::Below, 3839).unwrap();
        assert_eq!(layout.nudge(last, 1), last);
        assert_eq!(layout.nudge(last, 10), last);
        assert!(!covers(&right.tablet, &desk[1]));
    }

    #[test]
    fn magnetic_alignment_never_prevents_an_exact_nudge_or_partial_crossing() {
        let layout = FineLayout::new(&stepped_desk()).unwrap();
        let at = layout.nearest(1561, 1083, 10, None);
        assert_eq!(at.offset(), 480);
        assert_eq!(layout.nearest(1561, 1083, 0, None).offset(), 481);
        let last = layout.on(at.monitor, at.side, i32::MAX).unwrap();
        assert_eq!(last.crossing(), 1);
        let first = layout
            .on(layout.monitors[0], Side::Above, i32::MIN)
            .unwrap();
        assert_eq!(first.crossing(), 1);
    }

    #[test]
    fn fine_placement_survives_reconnect_and_never_borrows_an_absent_monitor() {
        let mut desk = stepped_desk();
        let layout = FineLayout::new(&desk).unwrap();
        let at = layout.on(desk[1], Side::Below, 960).unwrap();
        let saved = serde_json::to_string(&at.placement()).unwrap();
        let Placement::Fine(anchor) = serde_json::from_str(&saved).unwrap() else {
            panic!()
        };
        assert_eq!(layout.resolve(anchor), Some(at));
        desk[1].id = (2, 4);
        assert_eq!(
            FineLayout::new(&desk)
                .unwrap()
                .resolve(anchor)
                .unwrap()
                .monitor,
            desk[1]
        );
        desk[1].id = (1, 2);
        desk[1].width = 2560;
        desk[2].width = 720;
        desk[2].height = 960;
        let after = FineLayout::new(&desk).unwrap().resolve(anchor).unwrap();
        assert_eq!(after.tablet.right(), desk[1].right());
        let mut fake = Fake::new(&[desk[0], desk[2]]);
        assert_eq!(
            move_to(&mut fake, at.placement()),
            Err(NotMoved::OtherScreens)
        );
        assert_eq!(fake.applied, 0);
    }

    #[test]
    fn a_fine_move_after_recovering_the_primary_keeps_the_saved_layout_intact() {
        let desk = stepped_desk();
        let position = FineLayout::new(&desk)
            .unwrap()
            .on(desk[1], Side::Below, 83)
            .unwrap();
        let mut fake = Fake::new(&desk);
        let now = move_for_now(&mut fake, position.placement()).unwrap();
        assert_eq!(now[2], position.tablet);
        assert_eq!(fake.now, now);
        assert_eq!(fake.applied, 1);
        assert_eq!(fake.saved, desk);
    }

    #[test]
    fn a_driver_that_slips_one_unit_does_not_get_to_keep_the_change() {
        let desk = stepped_desk();
        let mut fake = Fake::new(&desk);
        let at = FineLayout::new(&desk).unwrap().nearest(1234, 1080, 0, None);
        fake.twist = Some(|screens| screens[2].left += 1);
        assert_eq!(move_to(&mut fake, at.placement()), Err(NotMoved::PutBack));
        assert_eq!(fake.now, desk);
        assert_eq!(fake.saved, desk);
        fake.refuses = true;
        assert_eq!(
            move_to(&mut fake, at.placement()),
            Err(NotMoved::Refused(1610))
        );
        assert_eq!(fake.now, desk);
    }

    #[test]
    fn fine_placement_checks_the_save_and_leaves_new_screens_alone() {
        let desk = stepped_desk();
        let at = FineLayout::new(&desk).unwrap().nearest(1345, 1080, 0, None);
        let mut fake = Fake::new(&desk);
        fake.slip_on_save = true;
        assert_eq!(move_to(&mut fake, at.placement()), Err(NotMoved::PutBack));
        assert_eq!(fake.now, desk);
        assert_eq!(fake.saved, desk);
        for read in 1..=3 {
            let mut fake = Fake::new(&desk);
            let new = screen(4, -1080, 0, 1080, 1920);
            fake.wakes = Some((read, new));
            assert_eq!(
                move_to(&mut fake, at.placement()),
                Err(NotMoved::OtherScreens)
            );
            assert!(fake.now.contains(&new));
            assert!(!fake.left_out);
            assert_eq!(fake.applied, read - 1);
        }
    }

    #[test]
    fn the_fine_offset_survives_a_restart_and_a_move_in_system_settings() {
        let dir = std::env::temp_dir().join(format!("eternal-desk-precise-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let desk = Desk::default();
        desk.open(&dir);
        let screens = stepped_desk();
        let layout = FineLayout::new(&screens).unwrap();
        let mut fake = Fake::new(&screens);
        let step = layout.nearest(1229, 1080, 0, None).placement();
        desk.seen(0, screens.to_vec(), Some(7));
        desk.ask_for(Some(7), step);
        desk.done(Some(7), step, &move_to(&mut fake, step));
        desk.ask_for(Some(9), Side::Right.into());
        desk.done(Some(9), Side::Right, &Ok(fake.now.clone()));
        assert!(desk.flush(Duration::from_secs(10)));
        let again = Desk::default();
        again.open(&dir);
        assert_eq!(again.remembered(7), Some(step));
        assert_eq!(again.remembered(9), Some(Placement::Side(Side::Right)));
        assert_eq!(again.remembered(10), None);
        again.seen(0, fake.now.clone(), Some(7));
        fake.now[2].left += 12;
        again.seen(0, fake.now.clone(), Some(7));
        assert_eq!(
            again.remembered(7),
            Some(layout.nearest(1241, 1080, 0, None).placement())
        );
        assert!(again.flush(Duration::from_secs(10)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_fine_move_is_saved_only_for_the_right_device_after_a_verified_move() {
        let screens = stepped_desk();
        let layout = FineLayout::new(&screens).unwrap();
        let first = layout.nearest(1315, 1080, 0, None).placement();
        let last = layout.nearest(1316, 1080, 0, None).placement();
        let desk = Desk::default();
        desk.ask_for(Some(7), first);
        assert_eq!(desk.pending(Some(8)), None);
        desk.ask_for(Some(7), first);
        desk.ask_for(Some(7), last);
        let mut fake = Fake::new(&screens);
        desk.done(Some(7), first, &move_to(&mut fake, first));
        assert_eq!(desk.placement(7), None);
        assert_eq!(desk.pending(Some(7)), Some(last));
        desk.done(Some(7), last, &move_to(&mut fake, last));
        assert_eq!(desk.placement(7), Some(last));
        assert_eq!(desk.placement(8), None);
        desk.ask_for(Some(7), Side::Below.into());
        let reset = desk.pending(Some(7)).unwrap();
        assert_eq!(reset, Placement::Reset(Side::Below));
        desk.done(Some(7), reset, &Err(NotMoved::NotExtended));
        assert_eq!(desk.placement(7), Some(last));
        desk.ask_for(Some(7), Side::Below.into());
        desk.done(Some(7), reset, &move_to(&mut fake, reset));
        assert_eq!(desk.placement(7), Some(Placement::Side(Side::Below)));
    }

    fn overlap(a: &Screen, b: &Screen) -> bool {
        a.left < b.right() && b.left < a.right() && a.top < b.bottom() && b.top < a.bottom()
    }

    fn desks() -> [Vec<Screen>; 4] {
        let main = screen(1, 0, 0, 1920, 1080);
        [
            vec![main, ipad(1920, 0)],
            // A tall screen on the left of the main one, a wide one below.
            vec![
                main,
                screen(2, -1080, -400, 1080, 1920),
                screen(3, 0, 1080, 2560, 1440),
                ipad(2560, 1080),
            ],
            // Stacked, with the primary at the bottom.
            vec![main, screen(2, 0, -1080, 1920, 1080), ipad(1920, 0)],
            // A corner between two screens.
            vec![
                main,
                screen(2, 1920, 1080, 1920, 1080),
                Screen {
                    width: 800,
                    height: 600,
                    ..ipad(1920, 480)
                },
            ],
        ]
    }

    #[test]
    fn the_ipad_goes_to_every_side_and_no_other_screen_moves() {
        for desk in desks() {
            for side in SIDES {
                let mut fake = Fake::new(&desk);
                let now = move_to(&mut fake, side).unwrap();
                assert_eq!(now, fake.now);
                assert_eq!(side_now(&now), Some(side), "{desk:?}");
                assert_eq!(own(&now), own(&desk), "{side:?}");
                let ipad = now.iter().find(|screen| screen.ipad).unwrap();
                assert!(own(&now).iter().all(|pc| !overlap(pc, ipad)), "{now:?}");
                assert!(own(&now).iter().any(|pc| touch(pc, ipad)), "{now:?}");
                assert_eq!(fake.saved, now, "Windows keeps it");
            }
        }
    }

    /// Windows puts a new screen right of the primary and moves the others
    /// along. Once the iPad goes, it moves them back, as it allows no gap.
    #[test]
    fn an_ipad_between_two_screens_goes_to_every_side_and_they_come_together() {
        let main = screen(1, 0, 0, 3440, 1440);
        let far = |left, top| screen(2, left, top, 1920, 1080);
        let third = |left, top| screen(3, left, top, 1280, 1024);
        let cases = [
            // The screens with the iPad between them, and without it.
            (
                vec![main, ipad(3440, 0), far(5860, 0)],
                vec![main, far(3440, 0)],
            ),
            (
                vec![main, ipad(-2420, 0), far(-4340, 200)],
                vec![main, far(-1920, 200)],
            ),
            (
                vec![main, ipad(0, 1440), far(0, 3108)],
                vec![main, far(0, 1440)],
            ),
            (
                vec![main, ipad(0, -1668), far(0, -2748)],
                vec![main, far(0, -1080)],
            ),
            // Two beyond it keep their places beside each other.
            (
                vec![main, ipad(3440, 0), far(5860, 0), third(7780, 100)],
                vec![main, far(3440, 0), third(5360, 100)],
            ),
        ];
        for (desk, alone) in cases {
            assert!(between(&desk), "{desk:?}");
            for side in SIDES {
                let mut fake = Fake::new(&desk);
                let now = move_to(&mut fake, side).unwrap();
                assert_eq!(side_now(&now), Some(side), "{desk:?}");
                assert_eq!(own(&now), own(&alone), "{side:?}");
                assert!(!between(&now), "{now:?}");
                assert_eq!(fake.saved, now);
            }
        }
        for desk in desks() {
            assert!(!between(&desk), "{desk:?}");
        }
    }

    /// The third monitor joins the two the iPad stands between, so it holds
    /// none apart. It is between them all the same, and goes to every side.
    #[test]
    fn an_ipad_between_two_of_three_monitors_goes_to_every_side() {
        let main = screen(1, 0, 0, 3840, 2160);
        let cases = [
            // A wide one below all three; 4K at 150 % beside Full HD at 100 %.
            vec![
                main,
                ipad(3840, 0),
                screen(2, 6260, 1080, 1920, 1080),
                screen(3, 1000, 2160, 7000, 1440),
            ],
            // One above the other, the iPad between, a tall one beside both.
            vec![
                screen(1, 0, 0, 2560, 1440),
                ipad(0, 1440),
                screen(2, 0, 3108, 1920, 1080),
                screen(3, -1440, 700, 1440, 2560),
            ],
        ];
        for desk in cases {
            assert!(between(&desk) && !holds_apart(&desk), "{desk:?}");
            for side in SIDES {
                let mut fake = Fake::new(&desk);
                let now = move_to(&mut fake, side).unwrap();
                assert_eq!(side_now(&now), Some(side), "{desk:?}");
                assert_eq!(own(&now), own(&desk), "{side:?}");
                assert!(!between(&now), "{now:?}");
                let ipad = now.iter().find(|screen| screen.ipad).unwrap();
                assert!(!own(&now).iter().any(|s| covers(ipad, s)), "{now:?}");
            }
        }
    }

    /// Turned, the iPad's screen stays on its side, against the PC's screens
    /// and over none of them, and turned back it is where it was.
    #[test]
    fn a_turned_ipad_stays_on_its_side_and_covers_nothing() {
        let turn = |desk: &[Screen]| {
            let mut after = desk.to_vec();
            let ipad = after.iter_mut().find(|screen| screen.ipad).unwrap();
            let size = (ipad.height, ipad.width);
            (ipad.left, ipad.top) = corner_for(desk, size).unwrap_or((ipad.left, ipad.top));
            (ipad.width, ipad.height) = size;
            after
        };
        for desk in desks() {
            for side in SIDES {
                let stands = move_to(&mut Fake::new(&desk), side).unwrap();
                let turned = turn(&stands);
                let ipad = *turned.iter().find(|screen| screen.ipad).unwrap();
                assert_eq!(side_now(&turned), Some(side), "{stands:?}");
                let pc = own(&turned);
                assert!(pc.iter().any(|s| touch(&ipad, s)), "{turned:?}");
                assert!(!pc.iter().any(|s| covers(&ipad, s)), "{turned:?}");
                assert_eq!(turn(&turned), stands, "and back");
            }
        }
    }

    /// Beside a screen, and growing into another: it goes past that one.
    /// Between two of the PC's, Windows closes or widens the gap itself.
    #[test]
    fn a_growing_ipad_makes_room_or_leaves_it_to_windows() {
        let main = screen(1, 0, 0, 3440, 1440);
        let tall = Screen {
            ipad: true,
            ..screen(99, 3440, 0, 1668, 2420)
        };
        let desk = [
            main,
            tall,
            screen(2, 0, 1440, 1920, 980),
            screen(3, 1000, 2420, 3440, 1440),
        ];
        let (left, top) = corner_for(&desk, (2420, 2600)).unwrap();
        let ipad = Screen {
            left,
            top,
            width: 2420,
            height: 2600,
            ..tall
        };
        assert!(!own(&desk).iter().any(|s| covers(&ipad, s)), "{ipad:?}");
        assert!(own(&desk).iter().any(|s| touch(&ipad, s)), "{ipad:?}");

        let between_two = [main, tall, screen(2, 5108, 0, 1920, 1080)];
        assert_eq!(corner_for(&between_two, (2420, 1668)), None);
    }

    /// Between two of the PC's screens those beyond it follow its edge, and
    /// everywhere else none of them moves.
    #[test]
    fn the_pcs_screens_have_one_right_place_for_each_size() {
        let main = screen(1, 0, 0, 1920, 1080);
        let other = |left, top| screen(2, left, top, 1920, 1080);
        // Turned from 2420x1668.
        for (stands, turned) in [
            // Right of the primary, then left of it, below it and above it.
            (
                [main, ipad(1920, 0), other(4340, 0)],
                [(1920, 0), (3588, 0)],
            ),
            (
                [main, ipad(-2420, 0), other(-4340, 0)],
                [(-1668, 0), (-3588, 0)],
            ),
            (
                [main, ipad(0, 1080), other(0, 2748)],
                [(0, 1080), (0, 3500)],
            ),
            (
                [main, ipad(0, -1668), other(0, -2748)],
                [(0, -2420), (0, -3500)],
            ),
            // At the edge of both: nobody makes room.
            (
                [main, ipad(1920, 0), other(-1920, 0)],
                [(1920, 0), (-1920, 0)],
            ),
        ] {
            let after = resized(&stands, (1668, 2420)).unwrap();
            assert_eq!(own(&after)[0], main);
            let corner = |ipad| {
                let screen = after.iter().find(|s| s.id.1 == ipad).unwrap();
                (screen.left, screen.top)
            };
            assert_eq!([corner(99), corner(2)], turned, "{stands:?}");
            // And back.
            let mut back = resized(&after, (2420, 1668)).unwrap();
            back.sort_by_key(|screen| (!screen.primary(), !screen.ipad));
            assert_eq!(back, stands);
        }
        // Beside its lower end only, the other would stand alone.
        let low = [
            main,
            Screen {
                ipad: true,
                ..screen(99, 1920, 0, 1668, 2420)
            },
            other(3588, 1700),
        ];
        assert_eq!(resized(&low, (2420, 1668)), None);
    }

    /// Windows moved one of the PC's screens for the iPad's new size: it is
    /// put back, or else the size with it, and Windows has that saved.
    #[test]
    fn a_new_size_leaves_the_pcs_screens_where_they_were() {
        let main = screen(1, 0, 0, 1920, 1080);
        let upright = |left, top| Screen {
            ipad: true,
            ..screen(99, left, top, 1668, 2420)
        };
        let beside = [main, screen(2, -1920, 0, 1920, 1080), ipad(1920, 0)];
        let between = [main, screen(2, 4340, 0, 1920, 1080), ipad(1920, 0)];
        // What Windows made of the turn, and where the second one belongs.
        for (before, now, belongs) in [
            (beside, [main, beside[1], upright(1920, 0)], -1920),
            (
                beside,
                [main, screen(2, -1920, 40, 1920, 1080), upright(1920, 0)],
                -1920,
            ),
            (
                between,
                [main, screen(2, 3588, 0, 1920, 1080), upright(1920, 0)],
                3588,
            ),
            // The iPad pushed to the far end.
            (
                between,
                [main, screen(2, 1920, 0, 1920, 1080), upright(3840, 0)],
                3588,
            ),
        ] {
            let there = now[1] == screen(2, belongs, 0, 1920, 1080);
            let stood = (before.to_vec(), before.to_vec());
            let mut fake = Fake::new(&now);
            assert_eq!(keep_own(&mut fake, &stood, true), Ok(!there), "{now:?}");
            assert_eq!(fake.applied, if there { 0 } else { 2 });
            let right = [main, screen(2, belongs, 0, 1920, 1080), upright(1920, 0)];
            assert_eq!((&fake.now[..], &fake.saved[..]), (&right[..], &right[..]));

            if there {
                continue;
            }
            let mut temporary = Fake::new(&now);
            assert_eq!(keep_own(&mut temporary, &stood, false), Ok(true));
            assert_eq!(temporary.now, right);
            assert_eq!(temporary.saved, now);
            assert_eq!(temporary.applied, 1);
            // Refused, or it moves them all the same: undone.
            let mut fake = Fake::new(&now);
            fake.refuses = true;
            assert_eq!(keep_own(&mut fake, &stood, true), Err(NotMoved::PutBack));
            assert_eq!((&fake.now, &fake.saved), (&stood.0, &stood.0));
            let mut fake = Fake::new(&now);
            fake.twist = Some(|now| {
                if now[2].height == 2420 {
                    now[1].top += 40;
                }
            });
            assert_eq!(keep_own(&mut fake, &stood, true), Err(NotMoved::PutBack));
            assert_eq!((&fake.now, &fake.saved), (&stood.0, &stood.0));
        }
        // One of them gone: nothing is tried.
        let mut fake = Fake::new(&[main, upright(1920, 0)]);
        let stood = (beside.to_vec(), beside.to_vec());
        assert_eq!(keep_own(&mut fake, &stood, true), Ok(false));
        assert_eq!(fake.applied, 0);
        // One of them goes while it is put back: nothing more is tried.
        let mut fake = Fake::new(&[main, screen(2, 3688, 0, 1920, 1080), upright(1920, 0)]);
        fake.twist = Some(|now| {
            now.remove(1);
        });
        assert_eq!(keep_own(&mut fake, &stood, true), Ok(false));
        assert_eq!((fake.applied, fake.now.len()), (1, 2));
    }

    const WAKES: Screen = Screen {
        id: (1, 3),
        ipad: false,
        left: -1920,
        top: 0,
        width: 1920,
        height: 1080,
    };

    /// It came on after `reads` more reads, or not at all: on, it stays on.
    /// Nothing that was applied left out a screen that was on.
    fn stays_on(fake: &Fake, what: &str) {
        let awake = fake.wakes.is_none();
        assert_eq!(fake.now.contains(&WAKES), awake, "{what}: {:?}", fake.now);
        assert!(!fake.left_out, "{what}");
    }

    /// Windows moves the second screen again after it was put back.
    const STUBBORN: fn(&mut Vec<Screen>) = |now| now[1].top += 40;

    /// A monitor of the PC wakes at any moment while the iPad's screen
    /// turns, or Windows can't say which screens are on.
    #[test]
    fn a_monitor_that_wakes_during_a_turn_stays_on() {
        let main = screen(1, 0, 0, 1920, 1080);
        let right = |left| screen(2, left, 0, 1920, 1080);
        let before = vec![main, right(4340), ipad(1920, 0)];
        let upright = Screen {
            ipad: true,
            ..screen(99, 1920, 0, 1668, 2420)
        };
        for reads in 0..8 {
            // Where Windows leaves the right one: at its place, or not, and
            // then it is put back, refused, or moved again.
            for case in 0..4 {
                let mut fake = Fake::new(&[main, right(3588 + 100 * case.min(1)), upright]);
                fake.refuses = case == 2;
                fake.twist = (case == 3).then_some(STUBBORN);
                fake.wakes = Some((reads, WAKES));
                let _ = keep_own(&mut fake, &(before.clone(), before.clone()), true);
                stays_on(&fake, &format!("case {case}, {reads} reads"));
                assert!(reads > 0 || fake.applied == 0, "left alone");
            }

            let mut fake = Fake::new(&[main, right(3688), upright]);
            fake.blind = Some(reads);
            fake.twist = Some(STUBBORN);
            let _ = keep_own(&mut fake, &(before.clone(), before.clone()), true);
            assert!(fake.applied < reads.max(1), "{reads}: not without looking");
        }
    }

    #[test]
    fn a_monitor_that_wakes_during_a_move_stays_on() {
        let desk = [
            screen(1, 0, 0, 1920, 1080),
            screen(2, 1920, 0, 1920, 1080),
            ipad(3840, 0),
        ];
        // After the first read, which the move starts from.
        for reads in 1..6 {
            for twist in [None, Some(STUBBORN)] {
                let mut fake = Fake::new(&desk);
                fake.twist = twist;
                fake.wakes = Some((reads, WAKES));
                let _ = move_to(&mut fake, Side::Above);
                stays_on(&fake, &format!("{reads} reads, {}", twist.is_some()));
            }
        }
    }

    #[test]
    fn an_ipad_already_on_that_side_is_left_exactly_where_it_is() {
        // Lined up with the bottom, as set in Windows' own settings.
        let desk = [screen(1, 0, 0, 3840, 2160), ipad(3840, 492)];
        let mut fake = Fake::new(&desk);
        assert_eq!(move_to(&mut fake, Side::Right), Ok(desk.to_vec()));
        assert_eq!(fake.applied, 0);
    }

    #[test]
    fn a_move_windows_refuses_changes_nothing() {
        let desk = [screen(1, 0, 0, 1920, 1080), ipad(1920, 0)];
        let mut fake = Fake::new(&desk);
        fake.refuses = true;
        assert_eq!(move_to(&mut fake, Side::Left), Err(NotMoved::Refused(1610)));
        assert_eq!((fake.applied, &fake.now[..]), (0, &desk[..]));
    }

    /// Nothing stops a change to the primary display.
    fn go() -> bool {
        true
    }

    /// `screens` moved together so that the one at `id` stands at `corner`.
    fn shifted(screens: &[Screen], corner: (i32, i32)) -> Vec<Screen> {
        screens
            .iter()
            .map(|s| Screen {
                left: s.left + corner.0,
                top: s.top + corner.1,
                ..*s
            })
            .collect()
    }

    /// Field data: one 1920x1080 monitor, then Windows made the iPad's new
    /// screen the primary display at the corner and put the monitor to its
    /// right. The monitor is the primary display again, the iPad's screen
    /// on its left as Windows had it, and nothing is saved.
    #[test]
    fn a_second_screen_windows_made_primary_gives_the_corner_back() {
        let monitor = Screen {
            id: (7, 2),
            ..screen(0, 0, 0, 1920, 1080)
        };
        let windows = [
            ipad(0, 0),
            Screen {
                left: 2420,
                ..monitor
            },
        ];
        let mut fake = Fake::new(&windows);
        assert_eq!(keep_primary(&mut fake, &[monitor], go), Ok(true));
        assert_eq!(fake.now, [ipad(-2420, 0), monitor]);
        assert_eq!(fake.saved, windows, "never saved");
        assert!(!fake.left_out);
        // Done: a second call changes nothing.
        assert_eq!(keep_primary(&mut fake, &[monitor], go), Ok(false));
        assert_eq!(fake.applied, 1);
    }

    #[test]
    fn every_pc_screen_keeps_its_place_beside_the_others() {
        for desk in desks() {
            let pc: Vec<Screen> = desk.iter().filter(|s| !s.ipad).copied().collect();
            let ipad_at = desk.iter().find(|s| s.ipad).unwrap();
            let windows = shifted(&desk, (-ipad_at.left, -ipad_at.top));
            let mut fake = Fake::new(&windows);
            assert_eq!(keep_primary(&mut fake, &pc, go), Ok(true), "{desk:?}");
            assert_eq!(fake.now, desk);
            assert_eq!(fake.saved, windows);
        }
    }

    #[test]
    fn a_primary_left_alone_is_not_touched() {
        for desk in desks() {
            let pc: Vec<Screen> = desk.iter().filter(|s| !s.ipad).copied().collect();
            let mut fake = Fake::new(&desk);
            assert_eq!(keep_primary(&mut fake, &pc, go), Ok(false));
            assert_eq!((fake.applied, &fake.now), (0, &desk));
        }
    }

    /// Anything but the PC's screens as they were and one second screen
    /// more is Windows' or the user's, and stays as it is.
    #[test]
    fn other_screens_or_another_arrangement_are_left_alone() {
        let main = screen(1, 0, 0, 1920, 1080);
        let left = screen(2, -1920, 0, 1920, 1080);
        let before = [main, left];
        let windows = shifted(&[main, left, ipad(1920, 0)], (-1920, 0));
        let mut moved_apart = windows.clone();
        moved_apart[1].top += 40;
        let mut resized = windows.clone();
        resized[0].width = 1280;
        let mut cloned = windows.clone();
        cloned[0].left = 0;
        let two_ipads = [windows.clone(), vec![ipad(-4000, 0)]].concat();
        let one_more = [windows.clone(), vec![screen(3, 0, 1080, 1920, 1080)]].concat();
        let lost = vec![windows[0], windows[2]];
        for now in [
            moved_apart,
            resized,
            cloned,
            two_ipads,
            one_more,
            lost,
            before.to_vec(),
        ] {
            let mut fake = Fake::new(&now);
            assert_eq!(
                keep_primary(&mut fake, &before, go),
                Err(NotMoved::NotExtended),
                "{now:?}"
            );
            assert_eq!((fake.applied, &fake.now), (0, &now));
        }
        // What was read before must be the PC's own screens, with one
        // primary display, none a copy.
        let mut fake = Fake::new(&windows);
        for before in [
            vec![],
            vec![main, ipad(1920, 0)],
            vec![left],
            vec![main, Screen { id: (1, 3), ..main }],
        ] {
            assert_eq!(
                keep_primary(&mut fake, &before, go),
                Err(NotMoved::NotExtended)
            );
        }
        assert_eq!((fake.applied, &fake.now), (0, &windows));
        // Windows can't say.
        fake.blind = Some(0);
        assert_eq!(
            keep_primary(&mut fake, &before, go),
            Err(NotMoved::NotExtended)
        );
        assert_eq!(fake.applied, 0);
    }

    #[test]
    fn a_primary_windows_refuses_or_spoils_is_left_as_windows_has_it() {
        let main = screen(1, 0, 0, 1920, 1080);
        let windows = shifted(&[main, ipad(1920, 0)], (-1920, 0));
        let mut fake = Fake::new(&windows);
        fake.refuses = true;
        assert_eq!(
            keep_primary(&mut fake, &[main], go),
            Err(NotMoved::Refused(1610))
        );
        assert_eq!((fake.applied, &fake.now[..]), (0, &windows[..]));

        let twists: [fn(&mut Vec<Screen>); 2] = [|now| now[0].top += 40, |now| now[1].left += 10];
        for twist in twists {
            let mut fake = Fake::new(&windows);
            fake.twist = Some(twist);
            assert_eq!(
                keep_primary(&mut fake, &[main], go),
                Err(NotMoved::OtherScreens)
            );
            let mut newer = shifted(&windows, (1920, 0));
            twist(&mut newer);
            assert_eq!(fake.now, newer);
            assert_eq!(fake.saved, windows);
            assert_eq!(fake.applied, 1);
        }

        // Another monitor comes on just before the change: nothing changes.
        let mut fake = Fake::new(&windows);
        let monitor = screen(3, 0, 1080, 1920, 1080);
        fake.wakes = Some((1, monitor));
        assert_eq!(
            keep_primary(&mut fake, &[main], go),
            Err(NotMoved::NotExtended)
        );
        assert_eq!(fake.applied, 0);
        assert_eq!(fake.now, [windows.clone(), vec![monitor]].concat());
    }

    /// Review of #488: what came after the change is Windows' or the
    /// user's. A target gone, a copy made or another monitor on since is
    /// never undone: the iPad that went is not brought back.
    #[test]
    fn a_primary_change_is_not_undone_over_a_newer_one() {
        let main = screen(1, 0, 0, 1920, 1080);
        let windows = shifted(&[main, ipad(1920, 0)], (-1920, 0));
        let kept = [main, ipad(1920, 0)];
        let twists: [fn(&mut Vec<Screen>); 4] = [
            |now| now.retain(|screen| !screen.ipad),
            |now| now.retain(|screen| screen.ipad),
            |now| now[1].left = now[0].left,
            |now| now.push(screen(3, 0, 1080, 1920, 1080)),
        ];
        for twist in twists {
            let mut fake = Fake::new(&windows);
            fake.twist = Some(twist);
            assert_eq!(
                keep_primary(&mut fake, &[main], go),
                Err(NotMoved::OtherScreens)
            );
            let mut twisted = kept.to_vec();
            twist(&mut twisted);
            assert_eq!(fake.now, twisted, "left as it came");
            assert_eq!((fake.applied, &fake.saved), (1, &windows));
        }
    }

    /// [`Fake`] whose screens have a refresh rate as well, which the
    /// screens read don't show, as Windows' modes. It changes after
    /// `changes` more reads, and with an arrangement applied.
    struct Refresh {
        fake: Fake,
        rate: u32,
        changes: Option<usize>,
        /// Set while Windows checks an arrangement.
        checking: Rc<Cell<bool>>,
        rechecked: Rc<Cell<bool>>,
    }

    impl Refresh {
        fn new(screens: &[Screen], changes: Option<usize>) -> Self {
            Self {
                fake: Fake::new(screens),
                rate: 60,
                changes,
                checking: Rc::default(),
                rechecked: Rc::default(),
            }
        }
    }

    impl Displays for Refresh {
        type Layout = (Vec<Screen>, u32);

        fn read(&mut self) -> Option<(Vec<Screen>, Self::Layout)> {
            if let Some(left) = self.changes.take() {
                match left.checked_sub(1) {
                    Some(left) => self.changes = Some(left),
                    None => self.rate = 144,
                }
            }
            let (screens, layout) = self.fake.read()?;
            Some((screens, (layout, self.rate)))
        }

        fn moved(&self, (layout, rate): &Self::Layout, screens: &[Screen]) -> Self::Layout {
            (self.fake.moved(layout, screens), *rate)
        }

        fn alike(&self, a: &Self::Layout, b: &Self::Layout) -> bool {
            self.rechecked.set(true);
            self.fake.alike(&a.0, &b.0) && a.1 == b.1
        }

        fn check(&mut self, (layout, _): &Self::Layout) -> Result<(), i32> {
            self.checking.set(true);
            self.fake.check(layout)
        }

        fn apply(&mut self, (layout, rate): &Self::Layout, keep: bool) -> Result<(), i32> {
            self.rate = *rate;
            self.fake.apply(layout, keep)
        }
    }

    /// Review of #488: a refresh rate changed while Windows checked the
    /// change, or after it, is never written over with the one read
    /// before.
    #[test]
    fn a_primary_change_never_writes_over_a_newer_mode() {
        let main = screen(1, 0, 0, 1920, 1080);
        let windows = shifted(&[main, ipad(1920, 0)], (-1920, 0));
        // While Windows checks it: nothing is written.
        let mut refresh = Refresh::new(&windows, Some(1));
        assert_eq!(
            keep_primary(&mut refresh, &[main], go),
            Err(NotMoved::NotExtended)
        );
        assert_eq!((refresh.fake.applied, refresh.rate), (0, 144));
        assert_eq!(refresh.fake.now, windows);
        // After the change, which didn't hold: not put back.
        let mut refresh = Refresh::new(&windows, Some(2));
        refresh.fake.twist = Some(|now| now[0].top += 40);
        assert_eq!(
            keep_primary(&mut refresh, &[main], go),
            Err(NotMoved::OtherScreens)
        );
        assert_eq!((refresh.fake.applied, refresh.rate), (1, 144));
        // The user can change position alone, keeping the rate.
        let mut refresh = Refresh::new(&windows, None);
        refresh.fake.twist = Some(|now| now[0].top += 40);
        assert_eq!(
            keep_primary(&mut refresh, &[main], go),
            Err(NotMoved::OtherScreens)
        );
        assert_eq!((refresh.fake.applied, refresh.rate), (1, 60));
        assert_eq!(refresh.fake.now[0].top, 40);
        assert_eq!(refresh.fake.saved, windows);
    }

    /// Review of #488: a Stop or mode change while Windows checks the
    /// change moves nothing.
    #[test]
    fn a_stop_while_windows_checks_the_primary_change_moves_nothing() {
        let main = screen(1, 0, 0, 1920, 1080);
        let windows = shifted(&[main, ipad(1920, 0)], (-1920, 0));
        let mut refresh = Refresh::new(&windows, None);
        let checking = refresh.checking.clone();
        let asked = Cell::new(0);
        let go = || {
            asked.set(asked.get() + 1);
            !checking.get()
        };
        assert_eq!(
            keep_primary(&mut refresh, &[main], go),
            Err(NotMoved::NotExtended)
        );
        assert_eq!(asked.get(), 1, "asked once checked");
        assert_eq!((refresh.fake.applied, &refresh.fake.now), (0, &windows));
        let mut refresh = Refresh::new(&windows, None);
        let rechecked = refresh.rechecked.clone();
        assert_eq!(
            keep_primary(&mut refresh, &[main], || !rechecked.get()),
            Err(NotMoved::NotExtended)
        );
        assert!(rechecked.get());
        assert_eq!((refresh.fake.applied, &refresh.fake.now), (0, &windows));
    }

    /// After the PC's primary display got its corner back, for now only, the
    /// iPad's side is not saved either: that would save the corner too.
    #[test]
    fn a_move_for_now_is_never_saved() {
        let desk = desks()[0].clone();
        let mut fake = Fake::new(&desk);
        let now = move_for_now(&mut fake, Side::Left).unwrap();
        assert_eq!(side_now(&now), Some(Side::Left));
        assert_eq!(fake.now, now);
        assert_eq!((fake.applied, &fake.saved), (1, &desk));
        let mut fake = Fake::new(&desk);
        move_to(&mut fake, Side::Left).unwrap();
        assert_eq!((fake.applied, &fake.saved), (2, &fake.now));
    }

    /// A lost screen, another primary display, or a PC screen pushed along:
    /// the arrangement from before comes back, and Windows never saved the
    /// other one, so a crash in between leaves nothing behind.
    #[test]
    fn a_move_that_disturbs_the_pc_screens_is_put_back_and_never_saved() {
        let desk = [
            screen(1, 0, 0, 1920, 1080),
            screen(2, -1920, 0, 1920, 1080),
            ipad(1920, 0),
        ];
        let twists: [fn(&mut Vec<Screen>); 4] = [
            |now| now.retain(|screen| screen.ipad),
            |now| {
                let (left, top) = now
                    .iter()
                    .find(|screen| screen.ipad)
                    .map(|screen| (screen.left, screen.top))
                    .unwrap();
                for screen in now {
                    screen.left -= left;
                    screen.top -= top;
                }
            },
            |now| now[1].top += 40,
            |now| now.retain(|screen| !screen.ipad),
        ];
        for twist in twists {
            let mut fake = Fake::new(&desk);
            fake.twist = Some(twist);
            assert_eq!(move_to(&mut fake, Side::Below), Err(NotMoved::PutBack));
            assert_eq!(fake.now, desk);
            assert_eq!(fake.saved, desk);
        }
    }

    #[test]
    fn a_desktop_that_is_not_the_pc_with_the_ipad_beside_it_is_left_alone() {
        let main = screen(1, 0, 0, 1920, 1080);
        for desk in [
            vec![main],
            vec![ipad(0, 0)],
            // The iPad is the primary display.
            vec![ipad(0, 0), screen(1, 2420, 0, 1920, 1080)],
            // The iPad copies the main screen.
            vec![main, ipad(0, 0)],
        ] {
            let mut fake = Fake::new(&desk);
            assert_eq!(
                move_to(&mut fake, Side::Left),
                Err(NotMoved::NotExtended),
                "{desk:?}"
            );
            assert_eq!(fake.applied, 0);
        }
    }

    #[test]
    fn a_side_is_remembered_for_the_ipad_the_user_moved_and_no_other() {
        let desk = Desk::default();
        let screens = vec![screen(1, 0, 0, 1920, 1080), ipad(1920, 0)];
        // Seen where Windows put it: nothing to remember.
        desk.seen(desk.moves(), screens.clone(), Some(7));
        assert_eq!(desk.remembered(7).map(Placement::side), None);
        assert_eq!(desk.side(7), Side::Right);

        desk.ask(Side::Left);
        assert_eq!(desk.side(7), Side::Left, "shown at once");
        let moved = vec![screens[0], ipad(-2420, 0)];
        desk.done(Some(7), Side::Left, &Ok(moved.clone()));
        desk.seen(desk.moves(), moved, Some(7));
        assert_eq!(desk.remembered(7).map(Placement::side), Some(Side::Left));
        assert_eq!(desk.remembered(8).map(Placement::side), None);

        // Moved in Windows' own settings since: that is where it stands.
        desk.seen(desk.moves(), vec![screens[0], ipad(0, 1080)], Some(7));
        assert_eq!(desk.remembered(7).map(Placement::side), Some(Side::Below));

        desk.ask(Side::Above);
        desk.done(Some(7), Side::Above, &Err(NotMoved::PutBack));
        assert_eq!(desk.remembered(7).map(Placement::side), Some(Side::Below));
        assert_eq!(desk.side(7), Side::Below);
    }

    /// While a new screen is still being put on its side, where macOS has it
    /// meanwhile is not the user's choice.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_side_macos_chose_is_not_remembered() {
        let main = screen(1, 0, 0, 1512, 982);
        let left = vec![main, ipad(-2420, 0)];
        let right = vec![main, ipad(1512, 0)];
        for (placing, remembered) in [(true, Side::Left), (false, Side::Right)] {
            let desk = Desk::default();
            desk.ask(Side::Left);
            desk.done(Some(7), Side::Left, &Ok(left.clone()));
            for screens in [&left, &right] {
                desk.seen(desk.moves(), screens.clone(), settled(Some(7), placing));
            }
            assert_eq!(desk.remembered(7).map(Placement::side), Some(remembered));
        }
    }

    /// Dragged between two monitors in Windows' own settings: the iPad isn't
    /// taken away from there when it connects again.
    #[test]
    fn an_ipad_put_between_two_monitors_in_windows_has_no_side_any_more() {
        let main = screen(1, 0, 0, 1920, 1080);
        let desk = Desk::default();
        desk.ask(Side::Left);
        assert!(!desk.between());
        let left = vec![main, screen(2, 1920, 0, 1920, 1080), ipad(-2420, 0)];
        desk.done(Some(7), Side::Left, &Ok(left.clone()));
        desk.seen(desk.moves(), left, Some(7));
        assert_eq!(desk.remembered(7).map(Placement::side), Some(Side::Left));

        let split = vec![main, screen(2, 4340, 0, 1920, 1080), ipad(1920, 0)];
        desk.seen(desk.moves(), split, Some(7));
        assert!(desk.between());
        assert_eq!(desk.remembered(7).map(Placement::side), None);
        // Asked for a side, it is on its way there.
        desk.ask(Side::Right);
        assert!(!desk.between());
        assert_eq!(desk.side(7), Side::Right);
    }

    #[test]
    fn a_side_windows_made_up_is_not_remembered() {
        let main = screen(1, 0, 0, 1920, 1080);
        let above = vec![main, ipad(0, -1668)];
        let desk = Desk::default();
        desk.ask(Side::Above);
        desk.done(Some(7), Side::Above, &Ok(above.clone()));
        desk.seen(desk.moves(), above.clone(), Some(7));
        // Smaller, and somewhere else: read once, and again a second later.
        let mut smaller = ipad(1920, 0);
        (smaller.width, smaller.height) = (1612, 1112);
        for _ in 0..2 {
            desk.seen(desk.moves(), vec![main, smaller], Some(7));
            assert_eq!(desk.remembered(7).map(Placement::side), Some(Side::Above));
        }
        // Gone, and back at the place Windows gives a new screen.
        for (screens, who) in [(vec![main], None), (vec![main, ipad(1920, 0)], Some(7))] {
            desk.seen(desk.moves(), screens, who);
        }
        assert_eq!(desk.remembered(7).map(Placement::side), Some(Side::Above));

        // The screen of another iPad, still where the first one's was.
        desk.ask(Side::Left);
        desk.done(Some(8), Side::Left, &Ok(above.clone()));
        desk.seen(desk.moves(), above, Some(7));
        desk.seen(desk.moves(), vec![main, ipad(1920, 0)], Some(8));
        assert_eq!(desk.remembered(8).map(Placement::side), Some(Side::Left));
    }

    #[test]
    fn a_move_that_failed_is_named_for_a_moment() {
        let failed = || {
            let desk = Desk::default();
            desk.ask(Side::Above);
            desk.done(Some(7), Side::Above, &Err(NotMoved::PutBack));
            assert_eq!(desk.failed(), Some(Failed::Move));
            desk
        };
        let desk = failed();
        let long_ago = Instant::now().checked_sub(FAILED_FOR).unwrap();
        desk.0.lock().failed = Some((Failed::Move, long_ago));
        assert_eq!(desk.failed(), None, "after a while");
        let desk = failed();
        desk.connected();
        assert_eq!(desk.failed(), None, "at the next connection");
        let desk = failed();
        desk.ask(Side::Left);
        assert_eq!(desk.failed(), None, "at the next move");

        // The iPad left before the move: nothing to say.
        desk.done(None, Side::Left, &Err(NotMoved::NotExtended));
        assert_eq!(desk.failed(), None);
        assert_eq!(desk.asked(), None);
    }

    #[test]
    fn a_read_from_before_a_move_does_not_undo_it() {
        let desk = Desk::default();
        let screens = vec![screen(1, 0, 0, 1920, 1080), ipad(1920, 0)];
        let before = desk.moves();
        desk.ask(Side::Left);
        desk.seen(before, screens.clone(), Some(7));
        assert_eq!(desk.side(7), Side::Left);
        desk.done(Some(7), Side::Left, &Ok(vec![screens[0], ipad(-2420, 0)]));
        desk.seen(before, screens, Some(7));
        assert_eq!(desk.side(7), Side::Left);
        assert_eq!(desk.remembered(7).map(Placement::side), Some(Side::Left));
    }

    /// Two quick moves: the first one's result doesn't settle the second.
    #[test]
    fn the_last_side_asked_for_wins() {
        let desk = Desk::default();
        let main = screen(1, 0, 0, 1920, 1080);
        desk.ask(Side::Left);
        desk.ask(Side::Above);
        desk.done(Some(7), Side::Left, &Ok(vec![main, ipad(-2420, 0)]));
        assert_eq!(desk.asked(), Some(Side::Above));
        assert_eq!(desk.remembered(7).map(Placement::side), None);
        desk.done(Some(7), Side::Above, &Ok(vec![main, ipad(0, -1668)]));
        assert_eq!(desk.remembered(7).map(Placement::side), Some(Side::Above));
    }

    #[test]
    fn sides_come_back_from_disk_and_unknown_ones_are_dropped() {
        let dir = std::env::temp_dir().join(format!("eternal-sides-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let desk = Desk::default();
        desk.open(&dir);
        desk.ask(Side::Above);
        desk.done(Some(7), Side::Above, &Ok(Vec::new()));
        assert!(desk.flush(std::time::Duration::from_secs(10)));
        let again = Desk::default();
        again.open(&dir);
        assert_eq!(again.side(7), Side::Above);

        std::fs::write(dir.join(SIDE_RECORD), r#"{"7":"diagonal","8":"left"}"#).unwrap();
        again.open(&dir);
        assert_eq!(
            (
                again.remembered(7).map(Placement::side),
                again.remembered(8).map(Placement::side)
            ),
            (None, Some(Side::Left))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Changes nothing: reads this PC's screens and asks Windows whether it
    /// would take them as they are.
    #[cfg(windows)]
    #[test]
    #[ignore = "reads this PC's screens; run explicitly, signed in"]
    fn this_pcs_screens_are_read_and_accepted() {
        let (screens, layout) = Windows.read().expect("the screens");
        println!("{screens:#?}");
        assert_eq!(screens.iter().filter(|s| s.primary()).count(), 1);
        assert_eq!(Windows.check(&layout), Ok(()));
    }

    /// Changes nothing: reads this Mac's screens.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "reads this Mac's screens; run explicitly"]
    fn this_macs_screens_are_read() {
        let (screens, _) = Mac.read().expect("the screens");
        println!("{screens:#?}");
        assert_eq!(screens.iter().filter(|s| s.primary()).count(), 1);
    }

    /// Moves the iPad's screen to each side and back, on this PC.
    #[cfg(windows)]
    #[test]
    #[ignore = "moves this PC's second screen; run explicitly, with an iPad on it"]
    fn this_pcs_second_screen_goes_to_each_side_and_back() {
        let (before, layout) = Windows.read().expect("the screens");
        let started = side_now(&before).expect("an iPad as a second screen");
        for side in [Side::Left, Side::Above, Side::Below, Side::Right, started] {
            let moved = move_to(&mut Windows, side);
            println!("{side:?}: {moved:?}");
            let now = moved.unwrap_or_else(|error| {
                let _ = Windows.apply(&layout, true);
                panic!("{side:?}: {error:?}");
            });
            let alone = without_ipad(&before).unwrap_or_else(|| own(&before));
            assert_eq!(own(&now), own(&alone), "the PC's own screens stay");
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        assert_eq!(Windows.apply(&layout, true), Ok(()));
        assert_eq!(Windows.read().map(|(now, _)| now), Some(before));
    }
}
