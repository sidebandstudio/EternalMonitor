//! What the small window next to the clock says and offers. It uses the home
//! page's words and its rules.
//! Coordinates are physical pixels, including on displays left of the primary.
use super::super::ScreenMode;
use crate::i18n::{self, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Button {
    Second,
    Mirror,
    Tablet,
    Open,
    Disconnect,
    Quit,
}

impl Button {
    pub(super) const ALL: [Self; 6] = [
        Self::Second,
        Self::Mirror,
        Self::Tablet,
        Self::Open,
        Self::Disconnect,
        Self::Quit,
    ];

    pub fn mode(self) -> Option<ScreenMode> {
        match self {
            Self::Second => Some(ScreenMode::Second),
            Self::Mirror => Some(ScreenMode::Mirror),
            Self::Tablet => Some(ScreenMode::Tablet),
            Self::Open | Self::Disconnect | Self::Quit => None,
        }
    }

    pub fn caption(self) -> &'static str {
        label(match self {
            Self::Second => tr("Second screen"),
            Self::Mirror => tr("Mirror"),
            Self::Tablet => tr("Graphics tablet"),
            Self::Open => tr("Open"),
            Self::Disconnect => tr("Disconnect"),
            Self::Quit => tr("Quit"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrayAction {
    Open,
    Mode(ScreenMode),
    Disconnect,
    Quit,
}

/// How things stand, as the home page tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Now {
    /// An iPad is connected; `true` over a cable.
    Connected(bool),
    /// It mirrors, because its second screen didn't start.
    MirroringForNow,
    Paused,
    /// An iPad waits for its code.
    Code,
    /// Something keeps iPads from connecting: what the home page calls it.
    InTheWay(&'static str),
    /// The user disconnected the iPad, and its cable is still in.
    Disconnected,
    Starting,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dot {
    Good,
    Problem,
    Quiet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TraySnapshot {
    pub now: Now,
    pub device: String,
    pub mode: ScreenMode,
}

/// Windows shapes and orders the characters itself.
pub(super) fn label(text: &'static str) -> &'static str {
    i18n::logical(text).unwrap_or(text)
}

impl TraySnapshot {
    /// An iPad is connected, so there is something to choose and to
    /// disconnect.
    pub fn live(&self) -> bool {
        matches!(
            self.now,
            Now::Connected(_) | Now::MirroringForNow | Now::Paused
        )
    }

    /// None for a button that isn't there now.
    pub fn action(&self, button: Button) -> Option<TrayAction> {
        match button {
            Button::Open => Some(TrayAction::Open),
            Button::Quit => Some(TrayAction::Quit),
            Button::Disconnect => self.live().then_some(TrayAction::Disconnect),
            Button::Second | Button::Mirror | Button::Tablet => {
                button.mode().filter(|_| self.live()).map(TrayAction::Mode)
            }
        }
    }

    pub fn title(&self) -> &str {
        label(match self.now {
            _ if self.live() && !self.device.trim().is_empty() => return &self.device,
            Now::Connected(_) | Now::MirroringForNow | Now::Paused => tr("Your iPad"),
            Now::Code => tr("Waiting for the code"),
            Now::InTheWay(status) => status,
            Now::Disconnected => tr("Disconnected"),
            Now::Starting => tr("Starting"),
            Now::Ready => tr("Ready for your iPad"),
        })
    }

    /// Across from the iPad's name.
    pub fn status(&self) -> &'static str {
        match self.now {
            Now::Connected(true) => label(tr("Cable")),
            // The same word in every language.
            Now::Connected(false) => "Wi-Fi",
            Now::MirroringForNow => label(tr("Mirroring for now")),
            Now::Paused => label(tr("Paused")),
            _ => "",
        }
    }

    /// In place of the modes while no iPad is connected.
    pub fn note(&self) -> &'static str {
        label(match self.now {
            Now::Connected(_) | Now::MirroringForNow | Now::Paused => return "",
            Now::Code => tr("Click Open to see the code."),
            Now::InTheWay(_) => tr("Click Open to see what to do."),
            Now::Disconnected => tr("Click Open to connect it again."),
            Now::Starting => tr("This takes a moment."),
            Now::Ready => tr("Open EternalMonitor on your iPad. It connects by itself."),
        })
    }

    pub fn dot(&self) -> Dot {
        match self.now {
            Now::Connected(_) | Now::Code | Now::Ready => Dot::Good,
            Now::MirroringForNow | Now::Paused | Now::InTheWay(_) | Now::Starting => Dot::Problem,
            Now::Disconnected => Dot::Quiet,
        }
    }

    /// The painted text isn't a control of its own: a screen reader gets it
    /// with the window's name.
    pub fn window_name(&self) -> String {
        let mode = Button::ALL
            .into_iter()
            .find(|button| self.live() && button.mode() == Some(self.mode))
            .map_or("", Button::caption);
        [
            "EternalMonitor",
            self.title(),
            self.status(),
            mode,
            self.note(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

/// A click on the icon while the window is open closes it: the click itself
/// arrives right after, and must not open it again.
pub(super) fn reopens(since_closed: Option<std::time::Duration>) -> bool {
    since_closed.is_none_or(|since| since > std::time::Duration::from_millis(300))
}

/// Work-area bounds in physical pixels `(left, top, right, bottom)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Where a window of `width` × `height` goes for the icon at `(x, y)`: over
/// it, or under it on a taskbar at the top, and inside `work`.
pub(super) fn place_popup(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    work: Bounds,
    margin: i32,
) -> (i32, i32) {
    let above = y >= work.top + (work.bottom - work.top) / 2;
    let fit = |at: i32, low: i32, high: i32, size: i32| {
        at.clamp(low + margin, (high - size - margin).max(low + margin))
    };
    (
        fit(x - width / 2, work.left, work.right, width),
        fit(
            if above { y - height } else { y },
            work.top,
            work.bottom,
            height,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const ALL: [Now; 9] = [
        Now::Connected(true),
        Now::Connected(false),
        Now::MirroringForNow,
        Now::Paused,
        Now::Code,
        Now::InTheWay("No network"),
        Now::Disconnected,
        Now::Starting,
        Now::Ready,
    ];

    fn snapshot(now: Now) -> TraySnapshot {
        TraySnapshot {
            now,
            device: "Sam's iPad".into(),
            mode: ScreenMode::Second,
        }
    }

    #[test]
    fn a_connected_ipad_has_its_modes_and_disconnect() {
        for now in ALL {
            let view = snapshot(now);
            let live = matches!(now, Now::Connected(_) | Now::MirroringForNow | Now::Paused);
            let offered: Vec<_> = Button::ALL
                .into_iter()
                .filter_map(|button| view.action(button))
                .collect();
            let expected = if live {
                vec![
                    TrayAction::Mode(ScreenMode::Second),
                    TrayAction::Mode(ScreenMode::Mirror),
                    TrayAction::Mode(ScreenMode::Tablet),
                    TrayAction::Open,
                    TrayAction::Disconnect,
                    TrayAction::Quit,
                ]
            } else {
                vec![TrayAction::Open, TrayAction::Quit]
            };
            assert_eq!(offered, expected, "{now:?}");
        }
    }

    #[test]
    fn one_line_says_how_things_stand() {
        let line = |now| {
            let view = snapshot(now);
            (view.title().to_string(), view.status(), view.dot())
        };
        let sam = || "Sam's iPad".to_string();
        assert_eq!(line(Now::Connected(true)), (sam(), "Cable", Dot::Good));
        assert_eq!(line(Now::Connected(false)), (sam(), "Wi-Fi", Dot::Good));
        assert_eq!(line(Now::Paused), (sam(), "Paused", Dot::Problem));
        assert_eq!(
            line(Now::MirroringForNow),
            (sam(), "Mirroring for now", Dot::Problem)
        );
        assert_eq!(
            line(Now::InTheWay("No network")),
            ("No network".into(), "", Dot::Problem)
        );
        assert_eq!(
            line(Now::Disconnected),
            ("Disconnected".into(), "", Dot::Quiet)
        );
        assert_eq!(
            line(Now::Ready),
            ("Ready for your iPad".into(), "", Dot::Good)
        );
        // Without an iPad, the place of the modes says what comes next.
        for now in ALL {
            let view = snapshot(now);
            assert_eq!(view.note().is_empty(), view.live(), "{now:?}");
        }
        // Without a name it is still an iPad.
        let mut view = snapshot(Now::Connected(true));
        view.device = " ".into();
        assert_eq!(view.title(), "Your iPad");
    }

    #[test]
    fn a_screen_reader_hears_the_state_and_the_chosen_mode() {
        let mut view = snapshot(Now::Connected(true));
        assert_eq!(
            view.window_name(),
            "EternalMonitor · Sam's iPad · Cable · Second screen"
        );
        view.mode = ScreenMode::Tablet;
        assert!(view.window_name().ends_with("Graphics tablet"));
        view.now = Now::Ready;
        assert_eq!(
            view.window_name(),
            "EternalMonitor · Ready for your iPad · Open EternalMonitor on your iPad. It connects by itself."
        );
    }

    #[test]
    fn a_click_on_the_icon_closes_an_open_window() {
        assert!(reopens(None));
        assert!(!reopens(Some(Duration::from_millis(120))));
        assert!(reopens(Some(Duration::from_millis(500))));
    }

    #[test]
    fn popup_placement_on_a_monitor_left_of_the_main_screen() {
        let work = Bounds {
            left: -1920,
            top: -120,
            right: 0,
            bottom: 920,
        };
        for (x, y) in [(-1890, -110), (-16, 914), (-680, 510)] {
            let (x, y) = place_popup(x, y, 668, 636, work, 12);
            assert!((work.left + 12..=work.right - 668 - 12).contains(&x));
            assert!((work.top + 12..=work.bottom - 636 - 12).contains(&y));
        }
    }

    #[test]
    fn popup_placement_stays_by_the_icon_and_inside_the_work_area() {
        let work = Bounds {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        // An icon on the taskbar: over the taskbar, in the middle of the icon.
        let at = place_popup(1700, 1056, 344, 206, work, 12);
        assert_eq!(at, (1700 - 172, 1032 - 206 - 12));
        // A taller window for the same icon keeps its foot where it was.
        let (_, y) = place_popup(1700, 1056, 344, 300, work, 12);
        assert_eq!(y + 300, at.1 + 206);
        // By the edge of the screen.
        let (x, _) = place_popup(1900, 1056, 344, 206, work, 12);
        assert_eq!(x, 1920 - 344 - 12);
        // Among the hidden icons, over the icon.
        let (_, y) = place_popup(1700, 940, 344, 206, work, 12);
        assert_eq!(y, 940 - 206);
        // A taskbar at the top.
        let (x, y) = place_popup(10, 10, 344, 206, work, 12);
        assert_eq!((x, y), (12, 12));
    }
}
