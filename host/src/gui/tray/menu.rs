//! What the small window next to the clock says and offers. It uses the home
//! page's words and its rules.
//! Coordinates are physical pixels, including on displays left of the primary.
use super::super::home::{about_this, has_own_name};
use super::super::ScreenMode;
use crate::i18n::{self, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Button {
    Second,
    Mirror,
    Tablet,
    StopCamera,
    Open,
    Disconnect,
    Quit,
}

impl Button {
    pub(super) const ALL: [Self; 7] = [
        Self::Second,
        Self::Mirror,
        Self::Tablet,
        Self::StopCamera,
        Self::Open,
        Self::Disconnect,
        Self::Quit,
    ];

    pub fn mode(self) -> Option<ScreenMode> {
        match self {
            Self::Second => Some(ScreenMode::Second),
            Self::Mirror => Some(ScreenMode::Mirror),
            Self::Tablet => Some(ScreenMode::Tablet),
            Self::StopCamera | Self::Open | Self::Disconnect | Self::Quit => None,
        }
    }

    pub fn caption(self) -> &'static str {
        label(match self {
            Self::Second => tr("Second screen"),
            Self::Mirror => tr("Mirror"),
            Self::Tablet => tr("Graphics tablet"),
            Self::StopCamera => tr("Stop the camera"),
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
    StopCamera,
    Disconnect,
    Quit,
}

/// How things stand, as the home page tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Now {
    /// An iPad is connected; `true` over a cable.
    Connected(bool),
    /// It mirrors, because its second screen didn't start.
    Fallback,
    /// It shows nothing, because its second screen didn't start (Linux).
    Stopped,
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
    /// None while the device shows only its buttons.
    pub mode: Option<ScreenMode>,
    /// The device whose camera is on, whichever shows the screen.
    pub camera: Option<String>,
}

/// Windows shapes and orders the characters itself.
pub(in crate::gui) fn label(text: &'static str) -> &'static str {
    i18n::logical(text).unwrap_or(text)
}

/// [`label`] for a text with a value in it. Not `trf`, which orders it for
/// egui, nor `spoken`: Windows would draw what sets the value apart.
pub(in crate::gui) fn label_with(key: &str, value: (&str, &str)) -> String {
    i18n::text_in(i18n::active(), key, &[value])
}

impl TraySnapshot {
    /// An iPad is connected, so there is something to choose and to
    /// disconnect.
    pub fn live(&self) -> bool {
        matches!(
            self.now,
            Now::Connected(_) | Now::Fallback | Now::Stopped | Now::Paused
        )
    }

    /// None for a button that isn't there now.
    pub fn action(&self, button: Button) -> Option<TrayAction> {
        match button {
            Button::Open => Some(TrayAction::Open),
            Button::Quit => Some(TrayAction::Quit),
            Button::StopCamera => self.camera.as_ref().map(|_| TrayAction::StopCamera),
            Button::Disconnect => self.live().then_some(TrayAction::Disconnect),
            Button::Second | Button::Mirror | Button::Tablet => {
                button.mode().filter(|_| self.live()).map(TrayAction::Mode)
            }
        }
    }

    /// Whether it is the button of the chosen mode.
    pub fn is_chosen(&self, button: Button) -> bool {
        button.mode().is_some() && button.mode() == self.mode
    }

    /// What a screen reader says for a button. The chosen mode is lit.
    pub fn button_name(&self, button: Button) -> String {
        let caption = button.caption();
        if self.is_chosen(button) {
            label_with("{name} (chosen)", ("name", caption))
        } else {
            caption.to_owned()
        }
    }

    pub fn title(&self) -> &str {
        label(match self.now {
            _ if self.live() && !self.device.trim().is_empty() => return &self.device,
            Now::Connected(_) | Now::Fallback | Now::Stopped | Now::Paused => tr("Your iPad"),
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
            Now::Connected(true) => label(tr("USB cable")),
            // The same word in every language.
            Now::Connected(false) => "Wi-Fi",
            Now::Fallback => label(tr("Mirroring for now")),
            Now::Stopped => label(tr("Screen sharing stopped")),
            Now::Paused => label(tr("Paused")),
            _ => "",
        }
    }

    /// In place of the modes while no iPad is connected.
    pub fn note(&self) -> &'static str {
        label(match self.now {
            Now::Connected(_) | Now::Fallback | Now::Stopped | Now::Paused => return "",
            Now::Code => tr("Click Open to see the code."),
            Now::InTheWay(_) => tr("Click Open to see what to do."),
            Now::Disconnected => tr("Click Open to connect it again."),
            Now::Starting => tr("This takes a moment."),
            Now::Ready => tr("Open EternalMonitor on your iPad. It connects by itself."),
        })
    }

    /// Over the button that stops it, or empty.
    pub fn camera_line(&self) -> String {
        match &self.camera {
            None => String::new(),
            Some(device) if has_own_name(device) => {
                label_with("The camera of {device} is on", ("device", device))
            }
            Some(device) => about_this(device, || label(tr("Your iPad's camera is on")).into()),
        }
    }

    pub fn dot(&self) -> Dot {
        match self.now {
            Now::Connected(_) | Now::Code | Now::Ready => Dot::Good,
            Now::Fallback | Now::Stopped | Now::Paused | Now::InTheWay(_) | Now::Starting => {
                Dot::Problem
            }
            Now::Disconnected => Dot::Quiet,
        }
    }

    /// The painted text isn't a control of its own: a screen reader gets it
    /// with the window's name.
    pub fn window_name(&self) -> String {
        let mode = Button::ALL
            .into_iter()
            .find(|button| self.live() && self.is_chosen(*button))
            .map_or("", Button::caption);
        [
            "EternalMonitor",
            self.title(),
            self.status(),
            mode,
            self.note(),
            &self.camera_line(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

/// A click on the icon while the window is open closes it as the mouse button
/// goes down. The click itself arrives when the button is let go, and must
/// not open it again: soon after, or after a while if the button went down
/// `on_the_icon`.
#[cfg(any(windows, test))]
pub(super) fn reopens(since_closed: Option<std::time::Duration>, on_the_icon: bool) -> bool {
    let click = std::time::Duration::from_millis(if on_the_icon { 5000 } else { 300 });
    since_closed.is_none_or(|since| since > click)
}

/// Work-area bounds in physical pixels `(left, top, right, bottom)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(windows, test))]
pub(super) struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Where a window of `width` × `height` goes for `icon`: `margin` over it, or
/// under it in the upper half of the screen, and inside `work`, which puts it
/// beside a taskbar at the side.
#[cfg(any(windows, test))]
pub(super) fn place_popup(
    icon: Bounds,
    width: i32,
    height: i32,
    work: Bounds,
    margin: i32,
) -> (i32, i32) {
    let middle = |low: i32, high: i32| low + (high - low) / 2;
    let x = middle(icon.left, icon.right) - width / 2;
    let y = if middle(icon.top, icon.bottom) >= middle(work.top, work.bottom) {
        icon.top - margin - height
    } else {
        icon.bottom + margin
    };
    let fit = |at: i32, low: i32, high: i32, size: i32| {
        at.clamp(low + margin, (high - size - margin).max(low + margin))
    };
    (
        fit(x, work.left, work.right, width),
        fit(y, work.top, work.bottom, height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const ALL: [Now; 10] = [
        Now::Connected(true),
        Now::Connected(false),
        Now::Fallback,
        Now::Stopped,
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
            mode: Some(ScreenMode::Second),
            camera: None,
        }
    }

    /// Also that of a device which isn't the screen, or while there is none.
    #[test]
    fn a_camera_that_is_on_can_be_stopped() {
        for now in ALL {
            let mut view = snapshot(now);
            assert_eq!(view.action(Button::StopCamera), None);
            view.camera = Some("Sam's iPhone".into());
            assert_eq!(
                view.action(Button::StopCamera),
                Some(TrayAction::StopCamera)
            );
            assert!(view.window_name().contains("Sam's iPhone"));
            view.camera = Some("iPad".into());
            assert_eq!(view.camera_line(), "Your iPad's camera is on");
            view.camera = Some("iPhone".into());
            assert_eq!(view.camera_line(), "Your iPhone's camera is on");
        }
    }

    #[test]
    fn windows_gets_texts_with_a_value_in_reading_order() {
        let mut view = snapshot(Now::Connected(false));
        view.camera = Some("Sam's iPhone".into());
        i18n::activate(i18n::Lang::Ar);
        let line = view.camera_line();
        let (caption, name) = (Button::Second.caption(), view.button_name(Button::Second));
        i18n::activate(i18n::Lang::En);
        let arabic = |key| i18n::text_in(i18n::Lang::Ar, key, &[]);
        let camera = arabic("The camera of {device} is on");
        assert_eq!(line, camera.replace("{device}", "Sam's iPhone"));
        assert_eq!(caption, arabic("Second screen"));
        assert_eq!(name, arabic("{name} (chosen)").replace("{name}", caption));
    }

    #[test]
    fn a_connected_ipad_has_its_modes_and_disconnect() {
        for now in ALL {
            let view = snapshot(now);
            let live = matches!(
                now,
                Now::Connected(_) | Now::Fallback | Now::Stopped | Now::Paused
            );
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
        assert_eq!(line(Now::Connected(true)), (sam(), "USB cable", Dot::Good));
        assert_eq!(line(Now::Connected(false)), (sam(), "Wi-Fi", Dot::Good));
        assert_eq!(line(Now::Paused), (sam(), "Paused", Dot::Problem));
        assert_eq!(
            line(Now::Fallback),
            (sam(), "Mirroring for now", Dot::Problem)
        );
        assert_eq!(
            line(Now::Stopped),
            (sam(), "Screen sharing stopped", Dot::Problem)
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
            "EternalMonitor · Sam's iPad · USB cable · Second screen"
        );
        view.mode = Some(ScreenMode::Tablet);
        assert!(view.window_name().ends_with("Graphics tablet"));
        // It shows its buttons.
        view.mode = None;
        assert_eq!(
            view.window_name(),
            "EternalMonitor · Sam's iPad · USB cable"
        );
        view.now = Now::Ready;
        assert_eq!(
            view.window_name(),
            "EternalMonitor · Ready for your iPad · Open EternalMonitor on your iPad. It connects by itself."
        );
    }

    #[test]
    fn a_click_on_the_icon_closes_an_open_window() {
        let after = |ms| Some(Duration::from_millis(ms));
        assert!(reopens(None, false));
        assert!(!reopens(after(120), false));
        assert!(reopens(after(500), false));
        // The mouse button was held on it for a moment.
        assert!(!reopens(after(2000), true));
        assert!(reopens(after(6000), true));
    }

    #[test]
    fn the_chosen_mode_is_told_by_its_button() {
        let view = snapshot(Now::Connected(true));
        let names = Button::ALL.map(|button| view.button_name(button));
        assert_eq!(
            names.iter().filter(|name| name.contains("chosen")).count(),
            1
        );
        assert_eq!(view.button_name(Button::Second), "Second screen (chosen)");
        assert_eq!(view.button_name(Button::Open), "Open");
        // The device shows its buttons, and all three lead back.
        let view = TraySnapshot { mode: None, ..view };
        for button in Button::ALL {
            assert_eq!(view.button_name(button), button.caption());
            assert!(!view.is_chosen(button), "{button:?}");
        }
        let modes = Button::ALL.into_iter().filter(|b| b.mode().is_some());
        assert!(modes.into_iter().all(|b| view.action(b).is_some()));
    }

    fn icon(left: i32, top: i32, width: i32, height: i32) -> Bounds {
        Bounds {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    #[test]
    fn popup_placement_on_a_monitor_left_of_the_main_screen() {
        let work = icon(-1920, -120, 1920, 1040);
        for (x, y) in [(-1890, -110), (-16, 914), (-680, 510)] {
            let (x, y) = place_popup(icon(x, y, 0, 0), 668, 636, work, 12);
            assert!((work.left + 12..=work.right - 668 - 12).contains(&x));
            assert!((work.top + 12..=work.bottom - 636 - 12).contains(&y));
        }
    }

    #[test]
    fn popup_placement_stays_by_the_icon_and_inside_the_work_area() {
        let work = icon(0, 0, 1920, 1032);
        let on_the_taskbar = icon(1684, 1036, 32, 40);
        let at = place_popup(on_the_taskbar, 344, 206, work, 12);
        assert_eq!(at, (1700 - 172, 1032 - 206 - 12));
        // A taller window for the same icon keeps its foot where it was.
        let (_, y) = place_popup(on_the_taskbar, 344, 300, work, 12);
        assert_eq!(y + 300, at.1 + 206);
        // By the edge of the screen.
        let (x, _) = place_popup(icon(1884, 1036, 32, 40), 344, 206, work, 12);
        assert_eq!(x, 1920 - 344 - 12);
    }

    #[test]
    fn popup_placement_leaves_the_icon_in_sight_on_every_side() {
        let screen = icon(0, 0, 1920, 1080);
        let side = |change: fn(&mut Bounds)| {
            let mut work = screen;
            change(&mut work);
            work
        };
        for (what, icon, work) in [
            (
                "bottom",
                icon(1684, 1036, 32, 40),
                side(|w| w.bottom = 1032),
            ),
            (
                "hidden icons",
                icon(1680, 920, 40, 40),
                side(|w| w.bottom = 1032),
            ),
            (
                "bottom, out of sight until used",
                icon(1684, 1036, 32, 40),
                screen,
            ),
            ("top", icon(1684, 4, 32, 40), side(|w| w.top = 48)),
            (
                "top, hidden icons",
                icon(1680, 100, 40, 40),
                side(|w| w.top = 48),
            ),
            ("left", icon(15, 1000, 32, 32), side(|w| w.left = 62)),
            ("right", icon(1873, 1000, 32, 32), side(|w| w.right = 1858)),
        ] {
            for (width, height) in [(344, 138), (388, 204)] {
                let (x, y) = place_popup(icon, width, height, work, 12);
                assert!(
                    x + width <= icon.left
                        || icon.right <= x
                        || y + height <= icon.top
                        || icon.bottom <= y,
                    "{what}: the window at {x}, {y} is on the icon"
                );
                assert!(
                    x >= work.left + 12 && x + width <= work.right - 12,
                    "{what}"
                );
                assert!(
                    y >= work.top + 12 && y + height <= work.bottom - 12,
                    "{what}"
                );
            }
        }
    }
}
