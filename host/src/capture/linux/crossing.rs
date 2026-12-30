//! Extend only the blocked part of an edge next to this session's iPad.
//! Let the compositor handle ordinary shared edges and all unrelated screens.

use super::layout::Layout;
use crate::input::CaptureGeometry as Rect;

pub(super) type Point = (i32, i32);

fn includes(r: Rect, (x, y): Point) -> bool {
    (r.left..r.left + r.width as i32).contains(&x) && (r.top..r.top + r.height as i32).contains(&y)
}

fn axes(r: Rect, horizontal: bool) -> (i32, i32, i32, i32) {
    let (right, bottom) = (r.left + r.width as i32, r.top + r.height as i32);
    if horizontal {
        (r.left, right, r.top, bottom)
    } else {
        (r.top, bottom, r.left, right)
    }
}

/// The portal reports physical pixels relative to the shared monitor.
/// Mutter's layout and EIS relative motions use logical desktop units.
/// Keep both endpoints exact even with fractional scaling.
fn desktop_point(rect: Rect, pixels: Rect, point: Point) -> Option<Point> {
    fn axis(x: i32, origin: i32, length: u32, count: u32) -> Option<i32> {
        let x = u32::try_from(x).ok()?;
        if x >= count || count < 2 || length < 2 {
            return None;
        }
        let den = u64::from(count - 1);
        let offset = (u64::from(x) * u64::from(length - 1) + den / 2) / den;
        origin.checked_add(i32::try_from(offset).ok()?)
    }
    Some((
        axis(point.0, rect.left, rect.width, pixels.width)?,
        axis(point.1, rect.top, rect.height, pixels.height)?,
    ))
}

/// GNOME reports the cursor only inside the granted monitor. A blocked
/// edge on the iPad can therefore be eased without observing the rest
/// of the desktop. Only relative motion uses the existing input grant.
pub(super) fn leave_ipad(
    panel: &super::layout::Display,
    portal: &super::Portal,
    pixels: Rect,
    point: Option<Point>,
    previous: &mut Option<Point>,
    input: &crate::input::linux::Channel,
) -> Result<(), super::Error> {
    let Some(screen) = panel.layout.screen(&panel.name) else {
        *previous = None;
        return Ok(());
    };
    let Some(now) = point.and_then(|p| desktop_point(screen, pixels, p)) else {
        *previous = None;
        return Ok(());
    };
    if !input.local_pointer_at(screen, now) {
        *previous = None;
        return Ok(());
    }
    let Some(old) = previous.replace(now) else {
        return Ok(());
    };
    if old == now {
        return Ok(());
    }
    let Some((edge, target)) = panel.layout.route(&panel.name, old, now) else {
        return Ok(());
    };
    let Some(grant) = portal.controls().and_then(|r| r.upgrade()) else {
        return Ok(());
    };
    let Some(eis) = grant.eis.get() else {
        return Ok(());
    };
    if crate::input::linux::locked() || !input.local_pointer() {
        return Ok(());
    }
    *previous = None;
    eis.relative(edge.0 - now.0, edge.1 - now.1)?;
    eis.relative(target.0 - edge.0, target.1 - edge.1)
}

impl Layout {
    pub(super) fn crossing(&self, ipad: &str, previous: Point, now: Point) -> Option<Point> {
        self.route(ipad, previous, now).map(|(_, target)| target)
    }
    /// KWin clamps a diagonal motion at the blocked edge. Bring the
    /// pointer to the shared portion first, then move across the seam.
    pub(super) fn route(&self, ipad: &str, previous: Point, now: Point) -> Option<(Point, Point)> {
        let from = self.0.iter().find(|p| includes(p.rect, now))?;
        if !includes(from.rect, previous) {
            return None;
        }
        for horizontal in [true, false] {
            let point = |x, y| if horizontal { (x, y) } else { (y, x) };
            let (x, y) = point(now.0, now.1);
            let (old, _) = point(previous.0, previous.1);
            let (left, right, top, bottom) = axes(from.rect, horizontal);
            let direction = (x - old).signum();
            if direction == 0 || !(direction < 0 && x == left || direction > 0 && x == right - 1) {
                continue;
            }
            // Something already occupies the next pixel. Do not interfere.
            if self
                .0
                .iter()
                .any(|p| includes(p.rect, point(x + direction, y)))
            {
                continue;
            }
            let target = self
                .0
                .iter()
                .filter_map(|p| {
                    if (from.name == ipad) == (p.name == ipad) {
                        return None;
                    }
                    let (l, r, t, b) = axes(p.rect, horizontal);
                    if l >= r
                        || t >= b
                        || top >= b
                        || bottom <= t
                        || if direction > 0 { l != right } else { r != left }
                    {
                        return None;
                    }
                    // A few pixels in from the corner avoids a bounce on the
                    // very next physical mouse event, and leaves the cursor visible.
                    let (t, b) = (top.max(t), bottom.min(b));
                    let margin = 3.min((b - t - 1) / 2);
                    let along = y.clamp(t + margin, b - margin - 1);
                    let across = (x + direction * 4).clamp(l, r - 1);
                    Some((y.abs_diff(along), (point(x, along), point(across, along))))
                })
                .min_by_key(|(d, _)| *d);
            if let Some((_, there)) = target {
                return Some(there);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::linux::layout::Panel;

    fn panel(name: &str, x: i32, y: i32, w: u32, h: u32) -> Panel {
        Panel {
            scales: None,
            name: name.into(),
            id: 0,
            primary: false,
            rect: Rect {
                left: x,
                top: y,
                width: w,
                height: h,
            },
        }
    }

    #[test]
    fn desktop_points_span_the_scaled_output_and_stop_at_its_edges() {
        let rect = panel("iPad", -1888, 70, 1888, 992).rect;
        let pixels = panel("stream", 0, 0, 2360, 1240).rect;
        assert_eq!(desktop_point(rect, pixels, (0, 0)), Some((-1888, 70)));
        assert_eq!(desktop_point(rect, pixels, (2359, 1239)), Some((-1, 1061)));
        assert_eq!(desktop_point(rect, pixels, (1180, 620)), Some((-944, 566)));
        assert_eq!(desktop_point(rect, pixels, (-1, 0)), None);
        assert_eq!(desktop_point(rect, pixels, (2360, 100)), None);
        assert_eq!(desktop_point(rect, pixels, (0, 1240)), None);
    }

    #[test]
    fn from_the_extra_160_rows_only_when_approaching_the_blocked_edge() {
        let desk = Layout(vec![
            panel("PC", 0, 0, 1920, 1080),
            panel("iPad", 1920, 0, 2360, 1240),
        ]);
        assert_eq!(
            desk.crossing("iPad", (1933, 1239), (1920, 1239)),
            Some((1916, 1076))
        );
        assert_eq!(
            desk.crossing("iPad", (1933, 1080), (1920, 1080)),
            Some((1916, 1076))
        );
        assert_eq!(
            desk.route("iPad", (1940, 1200), (1920, 1200)),
            Some(((1920, 1076), (1916, 1076)))
        );
        for y in 0..1080 {
            assert_eq!(desk.crossing("iPad", (1933, y), (1920, y)), None);
        }
        assert_eq!(desk.crossing("iPad", (1920, 1237), (1920, 1239)), None);
        assert_eq!(desk.crossing("iPad", (1933, 1150), (1921, 1150)), None);
        assert_eq!(desk.crossing("iPad", (1922, 1170), (1916, 1076)), None);
        assert_eq!(desk.crossing("other", (1933, 1239), (1920, 1239)), None);
    }

    #[test]
    fn either_monitor_can_be_larger_and_the_edge_can_be_vertical_or_horizontal() {
        let a = Layout(vec![
            panel("PC", 0, 0, 640, 900),
            panel("iPad", 640, 50, 800, 600),
        ]);
        assert_eq!(a.crossing("iPad", (636, 20), (639, 20)), Some((643, 53)));
        let mut b = Layout(vec![
            panel("PC", 0, 0, 1920, 1080),
            panel("iPad", 130, 1080, 1000, 1500),
        ]);
        assert_eq!(
            b.crossing("iPad", (1400, 1070), (1400, 1079)),
            Some((1126, 1083))
        );
        b.0.push(panel("other", 1130, 1080, 790, 1500));
        assert_eq!(b.crossing("iPad", (1400, 1070), (1400, 1079)), None);
        assert_eq!(b.crossing("iPad", (4, 1088), (4, 1080)), None);
    }
}
