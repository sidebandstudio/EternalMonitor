//! The second screen a viewer asked for. On GNOME its refresh rate is the
//! most pictures a second the viewer may get, never the moment's delivery:
//! Mutter keeps the rate its virtual monitor was made at, so a connection
//! that slows down for a while must not leave it at 60 Hz for good.

use super::Size;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Mode {
    pub size: Size,
    /// Only Mutter takes its rate from the stream. KWin and X11 choose the
    /// rate for a size themselves: theirs is None and never changes alone.
    pub hz: Option<u32>,
}

impl Mode {
    fn pixels(self) -> (u32, u32) {
        (self.size.width.into(), self.size.height.into())
    }
}

/// Whether the mode asked for changed, or a refused size is to be asked
/// for once more after the user chose it again.
pub(super) fn needs_change(
    requested: Option<Mode>,
    selected: Option<Mode>,
    live: (u32, u32),
    retry: bool,
) -> bool {
    requested != selected || (retry && selected.is_some_and(|mode| mode.pixels() != live))
}

#[derive(Debug, PartialEq)]
pub(super) enum Settle {
    Wait,
    /// The monitor and the stream both have the requested mode.
    Done,
    /// Only a new session can change it. Asked once per change.
    Reopen,
}

/// A change asked of the open stream.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pending {
    pub due: Instant,
    pub mode: Mode,
}

impl Pending {
    /// A PipeWire maximum is a limit on frames, not the monitor's refresh
    /// rate. Mutter may accept a 120 fps stream on its existing 60 Hz output.
    pub fn settle(
        &self,
        now: Instant,
        live: (u32, u32),
        pipewire: Option<u32>,
        active: Option<u32>,
    ) -> Settle {
        let rated = self
            .mode
            .hz
            .is_none_or(|hz| active == Some(hz) && pipewire.is_none_or(|cap| cap == hz));
        if live == self.mode.pixels() && rated {
            Settle::Done
        } else if now < self.due {
            Settle::Wait
        } else {
            Settle::Reopen
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn mode(size: &str, hz: Option<u32>) -> Option<Mode> {
        Some(Mode {
            size: size.parse().unwrap(),
            hz,
        })
    }

    #[test]
    fn a_refused_turn_is_retried_only_on_an_explicit_request() {
        let portrait = mode("1640x2360", None);
        let landscape = mode("2360x1640", None);
        let live = (1920, 1080);
        assert!(needs_change(landscape, portrait, live, false));
        assert!(!needs_change(portrait, portrait, live, false));
        assert!(needs_change(portrait, portrait, live, true));
        assert!(!needs_change(portrait, portrait, (1640, 2360), true));
        assert!(!needs_change(None, None, live, true));
    }

    #[test]
    fn only_a_new_rate_at_the_same_size_is_a_change_on_gnome() {
        let live = (2360, 1640);
        let at_60 = mode("2360x1640", Some(60));
        let at_120 = mode("2360x1640", Some(120));
        assert!(needs_change(at_60, at_120, live, false));
        assert!(needs_change(at_120, at_60, live, false));
        assert!(!needs_change(at_120, at_120, live, false));
        // A retry is for a refused size only, never for a rate.
        assert!(!needs_change(at_120, at_120, live, true));
        // KWin and X11 have no rate of their own to change.
        let kwin = mode("2360x1640", None);
        assert!(!needs_change(kwin, kwin, live, false));
    }

    #[test]
    fn a_new_rate_needs_the_monitor_to_change_even_if_the_stream_can_go_faster() {
        let now = Instant::now();
        let due = now + Duration::from_secs(5);
        let live = (2360, 1640);
        let pending = Pending {
            due,
            mode: mode("2360x1640", Some(120)).unwrap(),
        };
        for (stream, monitor) in [
            (Some(120), Some(60)),
            (None, Some(60)),
            (None, None),
            (Some(120), None),
            (Some(60), Some(120)),
        ] {
            assert_eq!(pending.settle(now, live, stream, monitor), Settle::Wait);
            assert_eq!(pending.settle(due, live, stream, monitor), Settle::Reopen);
        }
        for cap in [Some(120), None] {
            assert_eq!(pending.settle(now, live, cap, Some(120)), Settle::Done);
            assert_eq!(
                pending.settle(now, (1920, 1080), cap, Some(120)),
                Settle::Wait
            );
            assert_eq!(
                pending.settle(due, (1920, 1080), cap, Some(120)),
                Settle::Reopen
            );
        }
        let kwin = Pending {
            mode: mode("2360x1640", None).unwrap(),
            ..pending
        };
        assert_eq!(kwin.settle(now, live, Some(60), None), Settle::Done);
    }
}
