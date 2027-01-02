//! One geometry model for the desk editor and both display workers.
//! Offsets are in desktop units from the left or top of a particular monitor.
//! A destination must share an edge with it, never just a corner.

use super::{covers, extended, own, side_now, with_neighbours, Screen, Side};
use serde::{Deserialize, Serialize};

/// Keep reading and writing the original side strings for simple layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Placement {
    Side(Side),
    Fine(Anchor),
    /// An explicit reset must work even if the iPad is already on that side.
    /// Once applied, it is saved as a regular side.
    #[serde(skip)]
    Reset(Side),
}

impl From<Side> for Placement {
    fn from(side: Side) -> Self {
        Self::Side(side)
    }
}

impl Placement {
    pub fn side(self) -> Side {
        match self {
            Self::Side(side) | Self::Reset(side) => side,
            Self::Fine(anchor) => anchor.side,
        }
    }

    pub(crate) fn matches(self, screens: &[Screen]) -> bool {
        match self {
            Self::Fine(anchor) => Layout::new(screens).is_some_and(|layout| {
                layout
                    .resolve(anchor)
                    .is_some_and(|p| layout.tablet == p.tablet)
            }),
            Self::Side(side) | Self::Reset(side) => side_now(screens) == Some(side),
        }
    }
}

/// Remember the display and its geometry, never a global desktop coordinate
/// that could land on top of a different monitor after a dock or mode change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    monitor: (u64, u32),
    bounds: [i32; 4],
    side: Side,
    offset: i32,
    length: i32,
}

impl Side {
    pub(crate) fn horizontal(self) -> bool {
        matches!(self, Self::Above | Self::Below)
    }

    pub(crate) fn length(self, screen: Screen) -> i32 {
        if self.horizontal() {
            screen.width
        } else {
            screen.height
        }
    }

    fn start(self, screen: Screen) -> i32 {
        if self.horizontal() {
            screen.left
        } else {
            screen.top
        }
    }
}

fn geometry(screen: Screen) -> [i32; 4] {
    [screen.left, screen.top, screen.width, screen.height]
}

/// A single valid position. The preview and the position sent to the system
/// come from this same value, including when the offset was clamped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Position {
    pub monitor: Screen,
    pub side: Side,
    pub tablet: Screen,
}

impl Position {
    pub fn offset(self) -> i32 {
        self.side.start(self.tablet) - self.side.start(self.monitor)
    }

    pub fn placement(self) -> Placement {
        Placement::Fine(Anchor {
            monitor: self.monitor.id,
            bounds: geometry(self.monitor),
            side: self.side,
            offset: self.offset(),
            length: self.side.length(self.tablet),
        })
    }

    pub fn alignments(self) -> [i32; 3] {
        let end = self.side.length(self.monitor) - self.side.length(self.tablet);
        [0, end / 2, end]
    }

    /// Length of the shared edge where the pointer can cross.
    pub fn crossing(self) -> i32 {
        let offset = self.offset();
        (offset + self.side.length(self.tablet)).min(self.side.length(self.monitor)) - offset.max(0)
    }
}

/// Inclusive range of offsets along an exposed part of one edge.
#[derive(Clone, Copy, Debug)]
struct Segment {
    start: Position,
    low: i32,
    high: i32,
}

impl Segment {
    fn at(self, offset: i32) -> Position {
        let mut p = self.start;
        let offset = offset.clamp(self.low, self.high);
        if p.side.horizontal() {
            p.tablet.left += offset;
        } else {
            p.tablet.top += offset;
        }
        p
    }
}

pub(crate) const SIDES: [Side; 4] = [Side::Left, Side::Right, Side::Above, Side::Below];

pub(crate) struct Layout {
    pub monitors: Vec<Screen>,
    pub tablet: Screen,
    segments: Vec<Segment>,
}

impl Layout {
    pub fn new(screens: &[Screen]) -> Option<Self> {
        if !extended(screens) || screens.iter().any(|s| s.width <= 0 || s.height <= 0) {
            return None;
        }
        let tablet = *screens.iter().find(|s| s.ipad)?;
        let mut monitors = own(screens);
        // A tablet that is itself the only bridge between groups cannot be
        // dragged away without shifting physical monitors. Leave that to
        // the existing four-side command, which knows how to join groups.
        if with_neighbours(&mut monitors.clone(), 0).len() != monitors.len()
            || monitors
                .iter()
                .enumerate()
                .any(|(i, s)| monitors[..i].iter().any(|m| covers(s, m)))
        {
            return None;
        }
        monitors.sort_by_key(|m| (m.left, m.top, m.id));
        let mut segments = Vec::new();
        for &monitor in &monitors {
            for side in SIDES {
                let (left, top) = match side {
                    Side::Left => (monitor.left - tablet.width, monitor.top),
                    Side::Right => (monitor.right(), monitor.top),
                    Side::Above => (monitor.left, monitor.top - tablet.height),
                    Side::Below => (monitor.left, monitor.bottom()),
                };
                let start = Position {
                    monitor,
                    side,
                    tablet: Screen {
                        left,
                        top,
                        ..tablet
                    },
                };
                // At least one desktop unit of shared edge. Subtract every
                // forbidden interval in the strip swept by the whole tablet,
                // including screens that don't touch the selected monitor.
                let length = side.length(tablet);
                let mut parts = vec![Segment {
                    start,
                    low: 1 - length,
                    high: side.length(monitor) - 1,
                }];
                for &other in &monitors {
                    let blocked = if side.horizontal() {
                        top < other.bottom() && top + tablet.height > other.top
                    } else {
                        left < other.right() && left + tablet.width > other.left
                    };
                    if !blocked {
                        continue;
                    }
                    let from = side.start(other) - side.start(monitor);
                    let before = from - length;
                    let after = from + side.length(other);
                    let mut cut = Vec::new();
                    for part in parts {
                        if part.low <= before {
                            cut.push(Segment {
                                high: part.high.min(before),
                                ..part
                            });
                        }
                        if part.high >= after {
                            cut.push(Segment {
                                low: part.low.max(after),
                                ..part
                            });
                        }
                    }
                    parts = cut;
                }
                segments.extend(parts);
            }
        }
        Some(Self {
            monitors,
            tablet,
            segments,
        })
    }

    pub fn on(&self, monitor: Screen, side: Side, offset: i32) -> Option<Position> {
        self.segments
            .iter()
            .filter(|p| (p.start.monitor.id, p.start.side) == (monitor.id, side))
            .map(|p| p.at(offset))
            .min_by_key(|p| p.offset().abs_diff(offset))
    }

    /// An arrow at a gap in an edge should reach the next exposed part.
    /// Clamping to the nearest legal point each time can leave the keyboard
    /// stuck forever on one side of another monitor. This only moves the preview.
    pub fn nudge(&self, from: Position, delta: i32) -> Position {
        let at = from.offset();
        let to = at.saturating_add(delta);
        self.segments
            .iter()
            .filter(|part| part.start.monitor == from.monitor && part.start.side == from.side)
            .map(|part| part.at(to))
            .filter(|point| point.offset().cmp(&at) == delta.cmp(&0))
            .min_by_key(|point| point.offset().abs_diff(to))
            .unwrap_or(from)
    }

    /// Project the dragged corner onto all legal edges. At an inside corner
    /// prefer the longer crossing, then preserve the selected reference edge.
    pub fn nearest(&self, left: i32, top: i32, snap: i32, prefer: Option<Position>) -> Position {
        let (part, at) = self
            .segments
            .iter()
            .map(|&part| {
                let p = part.start;
                let offset = if p.side.horizontal() {
                    left - p.tablet.left
                } else {
                    top - p.tablet.top
                };
                (part, part.at(offset))
            })
            .min_by_key(|(_, p)| {
                let dx = i64::from(p.tablet.left) - i64::from(left);
                let dy = i64::from(p.tablet.top) - i64::from(top);
                let preferred =
                    prefer.is_some_and(|old| p.monitor == old.monitor && p.side == old.side);
                (dx * dx + dy * dy, -p.crossing(), !preferred)
            })
            .expect("a desk has at least one outside edge");
        let near = at
            .alignments()
            .into_iter()
            .filter(|&x| (part.low..=part.high).contains(&x))
            .min_by_key(|&x| at.offset().abs_diff(x));
        match near {
            Some(x) if (x - at.offset()).abs() <= snap => part.at(x),
            _ => at,
        }
    }

    pub fn current(&self) -> Position {
        self.nearest(self.tablet.left, self.tablet.top, 0, None)
    }

    /// Restore an anchor after a reconnect or a resolution change. Preserve
    /// exact units at the same size, alignments at either end or the centre,
    /// and otherwise the relative position of the tablet's centre.
    pub fn resolve(&self, anchor: Anchor) -> Option<Position> {
        let monitor = self
            .monitors
            .iter()
            .find(|m| m.id == anchor.monitor)
            .or_else(|| {
                self.monitors
                    .iter()
                    .find(|m| geometry(**m) == anchor.bounds)
            })?;
        let side = anchor.side;
        let old = if side.horizontal() {
            anchor.bounds[2]
        } else {
            anchor.bounds[3]
        };
        let new = side.length(*monitor);
        let length = side.length(self.tablet);
        if old <= 0 || anchor.length <= 0 || anchor.offset <= -anchor.length || anchor.offset >= old
        {
            return None;
        }
        let offset = if (old, anchor.length) == (new, length) {
            anchor.offset
        } else if anchor.offset == (old - anchor.length) / 2 {
            (new - length) / 2
        } else if anchor.offset == 0 {
            0
        } else if anchor.offset == old - anchor.length {
            new - length
        } else {
            let centre = f64::from(anchor.offset) + f64::from(anchor.length) / 2.0;
            (centre * f64::from(new) / f64::from(old) - f64::from(length) / 2.0).round() as i32
        };
        self.on(*monitor, side, offset)
    }
}
